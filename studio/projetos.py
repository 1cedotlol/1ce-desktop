# Diz se cada projeto do FL Studio conseguiria exportar stems agora, sem abrir o FL Studio (T248).
# Lê o .flp, procura cada sample no disco e cada plugin na lista que o próprio FL mantém. Só leitura: nada muda.
# "falta" só sai quando é certo. Na dúvida sai null com o motivo, nunca "provavel".
# Roda em segundo plano. O conteúdo de cada .flp fica em dados/projetos-flp.json (data e tamanho do arquivo);
# samples e plugins são procurados de novo a cada passada.
import ctypes, glob, hashlib, itertools, json, os, re, struct, sys, threading, time, uuid, winreg
from collections import defaultdict

import biblioteca as bib
import guarda

CACHE = os.path.join(bib.DADOS, "projetos-flp.json")
VERSAO = 1  # sobe quando ler() muda: o que estava guardado é lido de novo
# o que cada export do 1CE Desktop encontrou, uma linha por export (src-tauri/src/render/history.rs)
FEITOS = os.environ.get("STUDIO_EXPORTS_FEITOS") or os.path.join(
    os.environ.get("LOCALAPPDATA") or "", "1ce-desktop", "export-results.jsonl")


# ---------- o arquivo .flp ----------
# cabeçalho FLhd, depois FLdt com eventos: número, tamanho e valor
CANAL, TIPO, VERSAO_FL, SAMPLE, PLUGIN, PASTA, ESTADO = 64, 21, 199, 196, 201, 202, 213
USADOS = {CANAL, TIPO, VERSAO_FL, SAMPLE, PLUGIN, PASTA, ESTADO}
CLIPE = 4  # tipo do canal que só toca um arquivo de áudio
VST = "Fruity Wrapper"  # o FL usa este nome para qualquer plugin de outra marca; quem ele é está no ESTADO
# guardam de onde o áudio veio, mas levam uma cópia dele: o FL não reclama quando o arquivo de origem some
COM_COPIA = {"Newtone", "Newtime", "Edison"}
_AUDIO = re.compile(rb"(?i)\.\0?(?:w\0?a\0?v|m\0?p\0?3|o\0?g\0?g|f\0?l\0?a\0?c|a\0?i\0?f(?:\0?f)?|w\0?v|s\0?f\0?2|d\0?w\0?p)")
_CAMINHO = re.compile(r"(?i)(?:[a-z]:|%FLStudio\w+%)[\\/][^\0-\x1f\"*?<>|:]{1,240}\.\w+$")


def _eventos(b):
    if b[:4] != b"FLhd":
        raise ValueError("FLhd")
    i = 8 + int.from_bytes(b[4:8], "little")
    fim = i + 8 + int.from_bytes(b[i + 4:i + 8], "little")
    if b[i:i + 4] != b"FLdt" or fim > len(b) or fim == i + 8:
        raise ValueError("FLdt")
    i += 8
    while i < fim:
        e = b[i]
        i += 1
        if e < 192:
            n = 1 << (e >> 6)
        else:
            n = casa = 0
            while True:
                c = b[i]
                i += 1
                n |= (c & 127) << casa
                casa += 7
                if c < 128:
                    break
        if i + n > fim:
            raise ValueError("evento")
        if e in USADOS:
            yield e, b[i:i + n]
        i += n


def _texto(v):
    return v.decode("utf-16-le", "replace").split("\0", 1)[0]


def _vst(v):
    """Quem é o plugin: registros (número, tamanho, valor) depois da versão. 51 e 52: a identidade dele em VST2 e VST3."""
    r, i = {}, 4
    while i + 12 <= len(v):
        k, n = struct.unpack_from("<IQ", v, i)
        i += 12
        if n > len(v) - i:
            return None
        if k in (51, 52, 54, 55):
            r[k] = v[i:i + n]
        i += n
    ids = []
    if len(r.get(52, b"")) == 16:
        ids.append(str(uuid.UUID(bytes_le=r[52])))
    if len(r.get(51, b"")) >= 4 and any(r[51][:4]):
        ids.append(str(int.from_bytes(r[51][:4], "little")))
    return {"nome": r.get(54, b"").decode("utf-8", "replace").strip("\0 "), "ids": ids,
            "arq": r.get(55, b"").decode("utf-8", "replace").strip("\0")}


def _caminhos(v):
    """Os caminhos de áudio no meio do estado de um plugin, que pode ter megabytes: só lê o texto antes de cada extensão."""
    for m in _AUDIO.finditer(v):
        i = max(0, m.start() - 520)
        for t in (v[i:m.end()].decode("latin-1"), v[i + (m.end() + 1 - i) % 2:m.end() + 1].decode("utf-16-le", "replace")):
            c = _CAMINHO.search(t)
            if c:
                yield c[0]


def ler(caminho):
    """O que o projeto usa. ValueError ou IndexError: não é um .flp inteiro."""
    with open(caminho, "rb") as f:
        b = f.read()
    r = {"fl": "", "pasta": "", "samples": [], "vst": [], "nativos": [], "dentro": []}

    def poe(onde, x):
        if x not in r[onde]:
            r[onde].append(x)

    tipo = plug = None
    for e, v in _eventos(b):
        if e in (CANAL, PLUGIN) and plug == VST:
            poe("vst", None)  # um plugin de outra marca sem dizer qual
        if e == CANAL:
            tipo = plug = None
        elif e == TIPO:
            tipo = v[0]
        elif e == VERSAO_FL:
            r["fl"] = v.decode("ascii", "replace").strip("\0")
        elif e == PASTA:
            r["pasta"] = _texto(v)
        elif e == SAMPLE:
            s = _texto(v)
            if s or tipo == CLIPE:  # um clipe de áudio sem caminho: o FL avisa que falta, sem dizer o nome
                poe("samples", s)
        elif e == PLUGIN:
            plug = _texto(v)
            if plug and plug != VST:
                poe("nativos", plug)
        elif e == ESTADO:
            if plug == VST:
                poe("vst", _vst(v))
            elif plug not in COM_COPIA:
                for c in _caminhos(v):
                    poe("dentro", c)
            plug = None
    if plug == VST:
        poe("vst", None)
    return r


# ---------- este PC ----------
def _reg(chave, nome=None):
    """Um valor de HKCU\\Software\\Image-Line, ou todos os textos da chave. Sem a chave: None ou []."""
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\Image-Line\\" + chave) as k:
            if nome:
                return winreg.QueryValueEx(k, nome)[0]
            return [v for _, v, t in (winreg.EnumValue(k, i) for i in range(winreg.QueryInfoKey(k)[1])) if t == winreg.REG_SZ]
    except OSError:
        return None if nome else []


def _versao_exe(exe):
    """O primeiro número da versão do programa (24 no FL Studio 2024), ou None."""
    try:
        api = ctypes.WinDLL("version")
        n = api.GetFileVersionInfoSizeW(exe, None)
        dados = ctypes.create_string_buffer(n)
        p, t = ctypes.c_void_p(), ctypes.c_uint()
        if n and api.GetFileVersionInfoW(exe, 0, n, dados) and api.VerQueryValueW(dados, "\\", ctypes.byref(p), ctypes.byref(t)):
            return struct.unpack("<4I", ctypes.string_at(p, 16))[2] >> 16  # VS_FIXEDFILEINFO.dwFileVersionMS
    except OSError:
        pass
    return None


def onde_fl():
    """O FL Studio que o export usa e as pastas dele. Uma pasta que não existe vem como None."""
    exe = (bib.ler_json(bib.EXPORT_CFG, {}) or {}).get("executable") or _reg("Shared\\Paths", "FL Studio") or ""
    versao = _versao_exe(exe) if os.path.isfile(exe) else None
    usuario = os.path.join(_reg("Shared\\Paths", "Shared data") or os.path.join(bib.HOME, "Documents", "Image-Line"), "FL Studio")
    return {"versao": versao, "fabrica": os.path.dirname(exe) if versao else None,
            "usuario": usuario if os.path.isdir(usuario) else None,
            # Options > File settings > Browser extra search folders; cada valor é a pasta e uma vírgula
            "busca": [p for p in (v.rstrip(",").strip('"') for v in _reg(f"FL Studio {versao}\\Search paths")) if os.path.isabs(p)]}


_lista = {"sig": None, "v": None}


def _instalados(usuario):
    """A lista de plugins que o FL mantém, por identidade e por nome: {chave: [{nome, arq, bits}]}. None: não há lista.
    O FL não tira dela o que foi desinstalado, por isso quem usa confere se o arquivo existe."""
    nfos = glob.glob(os.path.join(glob.escape(usuario), "Presets", "Plugin database", "Installed", "**", "*.nfo"),
                     recursive=True) if usuario else []
    sig = hash(tuple((p, os.stat(p).st_mtime_ns) for p in nfos))
    if _lista["sig"] == sig:
        return _lista["v"]
    por = defaultdict(list)
    for p in nfos:
        with open(p, encoding="utf-8-sig", errors="replace") as f:
            k = dict(l.rstrip("\n").split("=", 1) for l in f if "=" in l)
        for i in itertools.takewhile(lambda i: f"ps_file_filename_{i}" in k, itertools.count()):
            x = {c: k.get(f"ps_file_{c}_{i}") or "" for c in ("name", "filename", "bitsize", "guid", "magic")}
            d = {"nome": x["name"] or k.get("ps_name") or "", "arq": x["filename"], "bits": x["bitsize"]}
            chaves = {"n:" + d["nome"].lower(), "n:" + (k.get("ps_name") or "").lower(), x["guid"].strip("{}").lower()}
            if x["magic"].lstrip("-").isdigit():
                chaves.add(str(int(x["magic"]) & 0xFFFFFFFF))
            for c in chaves - {"", "0", "n:", str(uuid.UUID(int=0))}:
                por[c].append(d)
    _lista.update(sig=sig, v=dict(por) or None)
    return _lista["v"]


def _nomes_em(pastas, limite, prazo=None):
    """Os nomes de arquivo nessas pastas e dentro delas. O segundo valor diz se deu para ver tudo."""
    nomes = set()
    for p in pastas:
        for _, _, fs in os.walk(p):
            nomes.update(f.lower() for f in fs)
            if len(nomes) > limite or (prazo and time.monotonic() > prazo):
                return nomes, False
    return nomes, True


class Ambiente:
    """O que existe neste PC, procurado uma vez por passada."""

    def __init__(self):
        self.fl = onde_fl()
        self.plugins = _instalados(self.fl["usuario"])
        self._ha, self._perto, self._busca = {}, {}, None

    def ha(self, p):
        if p not in self._ha:
            self._ha[p] = os.path.exists(p)
        return self._ha[p]

    def _abre(self, p):
        """O caminho com a pasta do FL no lugar da variável dela. None: não dá para saber onde fica."""
        var = re.match(r"%(\w+)%", p)
        base = var and {"flstudiofactorydata": self.fl["fabrica"], "flstudiouserdata": self.fl["usuario"]}.get(var[1].lower())
        return (base and base + p[var.end():]) if var else p

    def sample(self, p, pasta, dados):
        """True: está onde o projeto diz. False: não está em lugar nenhum. None: não dá para garantir."""
        fl, p, dados = self.fl, self._abre(p), self._abre(dados)
        if not p:
            return None
        if os.path.isabs(p):
            tenta = [p]
        else:
            fab = fl["fabrica"]
            tenta = [os.path.join(x, p) for x in
                     [pasta, dados, fl["usuario"], *([os.path.join(fab, "Data", "Patches"), os.path.join(fab, "Data"), fab] if fab else [])] if x]
        if any(self.ha(x) for x in tenta):
            return True
        # um arquivo com o mesmo nome por perto ou nas pastas em que o FL procura: pode ser ele, pode não ser
        nome = re.split(r"[\\/]", p)[-1].lower()
        if pasta not in self._perto:
            self._perto[pasta] = _nomes_em([pasta], 20000)
        if self._busca is None:
            fab = [os.path.join(fl["fabrica"], "Data", "Patches")] if fl["fabrica"] else []
            self._busca = _nomes_em(fab + fl["busca"], 500000, time.monotonic() + 20)
        return False if all(tudo and nome not in nomes for nomes, tudo in (self._perto[pasta], self._busca)) else None

    def nativo(self, nome):
        """Plugin do próprio FL. O Patcher leva outros plugins dentro dele, que não dá para ver."""
        if nome == "Patcher":
            return None
        fab = self.fl["fabrica"]
        return True if fab and any(self.ha(os.path.join(fab, "Plugins", "Fruity", t, nome)) for t in ("Generators", "Effects")) \
            or any(self.ha(x["arq"]) for x in (self.plugins or {}).get("n:" + nome.lower(), [])) else None

    def vst(self, v):
        """(nome, True | False | None) de um plugin de outra marca."""
        if not v or not (v["ids"] or v["nome"]):
            return None, None
        certos = [x for i in v["ids"] for x in self.plugins.get(i, [])]
        nome = v["nome"] or (certos[0]["nome"] if certos else "")
        if re.match(r"(?i)waveshell", nome) and certos:
            nome = certos[0]["nome"]  # todos os da Waves moram no mesmo arquivo: o nome do arquivo não diz nada
        vivos = [x for x in certos if x["arq"] and self.ha(x["arq"])]
        if any(x["bits"] != "32" for x in vivos):
            return nome, True
        # só em 32 bits (o export escondido já não conseguiu abrir), fora da lista do FL ou com outra identidade
        talvez = vivos or (v["arq"] and self.ha(v["arq"])) or any(
            self.ha(x["arq"]) for x in self.plugins.get("n:" + nome.lower(), []) if x["arq"])
        return nome, None if talvez else False


# ---------- a resposta ----------
def sai(st=None, motivo=None, plugins=(), samples=()):
    return {"st": st, "plugins": list(dict.fromkeys(plugins)), "samples": list(dict.fromkeys(samples)), "motivo": motivo}


def prever(l, pasta, amb):
    """Pela leitura do projeto: provavel, falta ou null com o motivo."""
    samples = {s: amb.sample(s, pasta, l["pasta"]) if s else False for s in l["samples"]}
    plugins = [(n, amb.nativo(n)) for n in l["nativos"]] + ([amb.vst(v) for v in l["vst"]] if amb.plugins else [])
    so = lambda ps: [n for n in ps if n]
    nome = lambda s: re.split(r"[\\/]", s)[-1]
    if any(x is False for x in samples.values()) or any(x is False for _, x in plugins):
        return sai("falta", None, so(n for n, x in plugins if x is False), so(nome(s) for s, x in samples.items() if x is False))
    if l["vst"] and not amb.plugins:
        return sai(motivo="sem_lista_plugins")
    # o áudio dentro de um plugin do FL: sumiu, mas ninguém viu ainda se o FL reclama
    dentro = [s for s in l["dentro"] if amb.sample(s, pasta, l["pasta"]) is not True]
    versao = re.match(r"\d+", l["fl"])
    velho = not amb.fl["versao"] or not versao or int(versao[0]) > amb.fl["versao"]  # projeto de um FL mais novo
    if velho or dentro or None in samples.values() or any(x is None for _, x in plugins):
        return sai(None, "duvida", so(n for n, x in plugins if x is None),
                    [nome(s) for s in [*(s for s, x in samples.items() if x is None), *dentro]])
    return sai("provavel")


def _feitos():
    """{(tamanho, sha256) do .flp: o que o último export dele encontrou}"""
    r = {}
    try:
        with open(FEITOS, encoding="utf-8") as f:
            linhas = f.readlines()
    except OSError:
        return r
    for l in linhas:
        try:
            x = json.loads(l)
            k = (x["bytes"], x["sha256"])
            if x["incomplete"]:
                m = x.get("missing") or {}
                r[k] = {"falta": {"plugins": list(m.get("plugins") or []), "samples": list(m.get("samples") or []),
                                  "mais": m.get("more") or 0, "em": x["at"]}}
            else:
                r[k] = {"stems": bool(x["stems"] or r.get(k, {}).get("stems"))}
        except (ValueError, KeyError, TypeError, AttributeError):
            continue  # uma linha cortada por uma queda de energia não estraga as outras
    return r


def _ainda_falta(f, l, pasta, amb):
    """Do que o FL acusou, o que não voltou desde então. None: voltou tudo."""
    aqui = {re.split(r"[\\/]", s)[-1].lower() for s in l["samples"] if s and amb.sample(s, pasta, l["pasta"])}
    samples = [s for s in f["samples"] if s.lower() not in aqui]
    novos = set()
    for v in l["vst"]:
        for x in [x for i in (v or {}).get("ids", []) for x in (amb.plugins or {}).get(i, [])]:
            if x["arq"] and amb.ha(x["arq"]) and os.path.getctime(x["arq"]) > f["em"]:
                novos.update((v["nome"].lower(), x["nome"].lower()))  # instalado depois daquele export
    plugins = [p for p in f["plugins"] if p.lower() not in novos]
    if not (samples or plugins or f["mais"]) and (f["samples"] or f["plugins"]):
        return None
    return plugins, samples


def responder(flp, l, pasta, amb, feitos):
    """A previsão mais o que um export de verdade deste mesmo arquivo já mostrou."""
    p = prever(l, pasta, amb)
    tam = os.path.getsize(flp)
    if not any(k[0] == tam for k in feitos):
        return p
    with open(flp, "rb") as f:
        feito = feitos.get((tam, hashlib.sha256(f.read()).hexdigest()))
    if not feito:
        return p
    if feito.get("falta"):
        ainda = _ainda_falta(feito["falta"], l, pasta, amb)
        return sai("falta", None, p["plugins"] * (p["st"] == "falta") + ainda[0],
                    p["samples"] * (p["st"] == "falta") + ainda[1]) if ainda else p
    if p["st"] == "falta":
        return p  # exportou inteiro, mas algo sumiu do PC depois
    return sai("confirmado" if feito["stems"] else "provavel")


# ---------- a passada ----------
_lidos = None  # {caminho do .flp: {"k": [data, tamanho], "l": ler() ou None}}
_no_disco = None  # o que já está no CACHE
_passe = None


class _Passe:
    def __init__(self, projetos):
        self.projetos, self.prontos, self.fim = projetos, {}, False


def _um(flp, lidos, amb, feitos):
    try:
        st = os.stat(flp)
        k = [st.st_mtime_ns, st.st_size]
        c = lidos.get(flp)
        if not c or c["k"] != k:
            try:
                c = {"k": k, "l": ler(flp)}
            except (ValueError, IndexError):
                c = {"k": k, "l": None}
            lidos[flp] = c
        if c["l"]:
            return responder(flp, c["l"], os.path.dirname(flp), amb, feitos)
    except Exception as e:  # um projeto estranho ou preso por outro programa não para os outros
        print(f"projeto não conferido: {type(e).__name__}", file=sys.stderr, flush=True)
    return sai(motivo="ilegivel")


def _roda(p, ao_fim):
    global _lidos, _no_disco
    try:
        if _lidos is None:
            d = bib.ler_json(CACHE, None)
            _lidos = d["p"] if isinstance(d, dict) and d.get("v") == VERSAO and isinstance(d.get("p"), dict) else {}
            _no_disco = dict(_lidos)
        amb, feitos = Ambiente(), _feitos()
        for bid, flp in p.projetos.items():
            if p is not _passe:
                return
            p.prontos[bid] = _um(flp, _lidos, amb, feitos)
        agora = {f: _lidos[f] for f in p.projetos.values() if f in _lidos}
        if p is _passe and agora != _no_disco:
            _lidos, _no_disco = agora, dict(agora)
            guarda.escrever(CACHE, json.dumps({"v": VERSAO, "p": agora}, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
    except Exception as e:
        print(f"checagem dos projetos: {type(e).__name__}: {e}", file=sys.stderr, flush=True)
    finally:
        if p is _passe:
            for bid in p.projetos:
                p.prontos.setdefault(bid, sai(motivo="ilegivel"))  # ninguém fica "verificando" para sempre
            p.fim = True
            ao_fim()


def comeca(projetos, ao_fim):
    """Confere {id do beat: caminho do .flp} em segundo plano e volta na hora. A passada anterior para."""
    global _passe
    _passe = p = _Passe(projetos)
    threading.Thread(target=_roda, args=(p, ao_fim), daemon=True).start()


def estados():
    """{id do beat: resposta} do que já foi conferido. Só da memória."""
    return _passe.prontos.copy() if _passe else {}


def terminou():
    return bool(_passe and _passe.fim)
