# Biblioteca local: pastas de beats escolhidas pelo usuário, leitura das pastas e regras de nome.
# Tudo aqui só lê o disco; renomear fica em nomes.py.
import hashlib, json, os, re, threading, time, unicodedata
from collections import Counter
from functools import lru_cache

import guarda

HERE = os.path.dirname(os.path.abspath(__file__))
DADOS = os.environ.get("STUDIO_DADOS") or os.path.join(HERE, "dados")  # outra pasta só para testes
CONFIG = os.path.join(DADOS, "config.json")
MUSICAS = os.path.join(DADOS, "musicas.json")  # respostas "mesmo beat / música com voz / não tem a ver" (musica.py)
# ajustes de export do 1CE Desktop: a pasta Projects entra sozinha na lista (o export move os beats para lá)
EXPORT_CFG = os.environ.get("STUDIO_EXPORT_CONFIG") or os.path.join(
    os.environ.get("APPDATA") or os.path.expanduser("~"), "lol.onece.desktop", "export-config.json")
HOME = os.path.expanduser("~")

AUDIO = (".mp3", ".wav")
AUDIO_TODOS = (".mp3", ".wav", ".flac", ".m4a", ".aif", ".aiff", ".ogg", ".aac", ".opus")
SKIP = {"backup", "audio", "samples", "stems"}
KEY_RE = re.compile(r"\b(\d{2,3})\s*(?:bpm)?\s+([a-g][#b]?m?)(?=\s|$|@|\))", re.I)
# "c# 140 nome": tom antes do BPM no começo do nome
KEY_INI = re.compile(r"^\s*(?P<k>[a-g][#b]?m?)\s+(?P<b>\d{2,3})\b", re.I)


# Arquivos de fora e caches, que podem ser refeitos. O que é do usuário (login, pastas, votos…) passa por guarda.ler/gravar.
def ler_json(path, padrao):
    try:
        dados = guarda.ler_bytes(path)
        return padrao if dados is None else json.loads(dados.decode("utf-8-sig"))
    except (OSError, ValueError):
        return padrao


def gravar_json(path, obj):
    guarda.escrever(path, guarda.em_json(obj))


# ---------- ajustes ----------
def config():
    c = guarda.ler(CONFIG, {}, lambda c: all(isinstance(c.get(k, []), list) for k in ("pastas", "tags")))
    c.setdefault("pastas", [])
    c.setdefault("tags", [])
    return c


_TAGS = {"v": None}


def salvar_config(c):
    guarda.gravar(CONFIG, c)
    _TAGS["v"] = None


def tags():
    """Assinaturas do produtor: a primeira entra nos nomes novos; todas são ignoradas na comparação."""
    if _TAGS["v"] is None:
        t = [x for x in config().get("tags") or [] if x]
        if not t:
            # sem ajuste: usa a @ mais comum nos nomes das pastas
            cont = Counter(h.lower() for b in beats().values() for h in re.findall(r"@[\w.]+", b["nome"]))
            t = [cont.most_common(1)[0][0]] if cont else []
        _TAGS["v"] = t
    return _TAGS["v"]


# ---------- nomes ----------
def sem_ext(nome):
    base, ext = os.path.splitext(nome)
    return base if ext.lower() in AUDIO_TODOS + (".flp", ".zip") else nome


def notas(s):
    s = s.replace("♯", "#").replace("♭", "b")
    return re.sub(r"\b([a-g][#b]?)\s+(major|minor)\b", lambda m: m[1] + ("m" if m[2].lower() == "minor" else ""), s, flags=re.I)


def norm(s):
    """Forma de comparar nomes: sem extensão, sem @assinaturas, sem 'prod'/'master', minúsculo."""
    s = notas(sem_ext(str(s))).lower()
    s = re.sub(r"@[\w.]+", " ", s)
    palavras_tag = {t.lstrip("@").lower() for t in tags()}
    s = " ".join(w for w in re.sub(r"[^\w#]+", " ", s).split() if w not in palavras_tag)
    s = re.sub(r"\b(prod|master|mixed|mix|final|ft|feat|x)\b", " ", s)
    return " ".join(s.split())


def _chave(s):
    """Como norm(), mas sem as assinaturas de Ajustes: a leitura das pastas não pode depender dela mesma."""
    s = re.sub(r"@[\w.]+", " ", notas(sem_ext(str(s))).lower())
    s = re.sub(r"\b(prod|master|mixed|mix|final|ft|feat|x)\b", " ", re.sub(r"[^\w#]+", " ", s))
    return " ".join(s.split())


def palavras(s):
    return [w for w in norm(s).split()
            if not re.fullmatch(r"\d+|[a-g][#b]?|[a-g][#b]?m(?:in|aj)?|bpm|v\d+", w)]


# ---------- dicas de "som com voz" no nome ----------
# "@" não conta: nos nomes do produtor, @ marca quem produziu (a própria assinatura ou um parceiro).
_SEM_VOZ = re.compile(r"\b(?:sem voz|no vocals?|without vocals?)\b")
_FEAT = r"(?<![\w])(?:featuring|feat\.?|ft\.?|part\.)(?=\s|$|[(\[])"
_MUS = re.compile(_FEAT + r"|\b(?:com voz|vocals?|voz|vox|guia)\b")
_BEAT = re.compile(r"\b(?:instrumental|inst|type beat|beat|\d{2,3}\s?bpm)\b")
_ACAPELLA = re.compile(r"\b(?:a\s?capp?ella|acc?app?ella)\b")


def _simples(s):
    s = unicodedata.normalize("NFKD", notas(sem_ext(str(s)))).encode("ascii", "ignore").decode().lower()
    return " ".join(re.sub(r"[_]+", " ", s).split())


def dicas(nome):
    """{'musica', 'beat', 'acapella'}: o que o nome sugere. Só sugere; quem decide é o usuário na Review."""
    s = _simples(nome)
    acap = bool(_ACAPELLA.search(s))
    s2 = _SEM_VOZ.sub(" ", s)
    bpm, tom = parse_name(sem_ext(str(nome)))
    beat = bool(_BEAT.search(s)) or s2 != s or bool(bpm and tom)
    return {"musica": bool(_MUS.search(s2)) or acap, "beat": beat, "acapella": acap}


def sinal(nome):
    """'musica', 'beat' ou None (sem dica, ou dicas dos dois lados)."""
    d = dicas(nome)
    if d["musica"] and not d["beat"]:
        return "musica"
    if d["beat"] and not d["musica"]:
        return "beat"
    return None


def tem_voz(nome):
    return dicas(nome)["musica"]


def sem_dicas(nome):
    """(título sem as dicas de voz, artista ou None). "square ft Nelso" -> ("square", "Nelso")."""
    s = notas(sem_ext(str(nome))).strip()
    artista = None
    m = re.search(r"[(\[]?\s*" + _FEAT + r"\s*(?P<a>[^()\[\]]*)[)\]]?", s, re.I)
    if m:
        a = re.split(r"\s+-\s+|\bprod\b", m["a"], 1, flags=re.I)[0]
        a = re.sub(r"(?:\s+(?:\d+(?:\.\d+)?|[a-g][#b]?m?|bpm))+\s*$", "", " " + a.replace("@", " "), flags=re.I)
        a = " ".join(a.split()).strip(" ,.-_")
        artista = a[:80] or None
        s = (s[:m.start()] + " " + s[m.end():]).strip()
    s = re.sub(r"(?i)\b(?:com voz|vocals?|voz|vox|guia|a\s?capp?ella)\b", " ", s)
    s = re.sub(r"[(\[]\s*[)\]]", " ", s)
    return " ".join(s.split()).strip(" -_"), artista


# ---------- duração e marca do arquivo (para separar renders completos de one-shots e lembrar respostas) ----------
_BR = {3: [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
       2: [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]}
_SR = {3: [44100, 48000, 32000], 2: [22050, 24000, 16000], 0: [11025, 12000, 8000]}


def _dur_wav(f, size):
    h = f.read(12)
    if h[:4] not in (b"RIFF", b"RF64") or h[8:12] != b"WAVE":
        return None
    taxa = None
    for _ in range(64):
        ch = f.read(8)
        if len(ch) < 8:
            return None
        cid, n = ch[:4], int.from_bytes(ch[4:], "little")
        if cid == b"fmt ":
            fmt = f.read(n)
            taxa = int.from_bytes(fmt[8:12], "little")
            f.seek(n & 1, 1)
        elif cid == b"data":
            if not taxa:
                return None
            resto = size - f.tell()
            return (resto if n in (0, 0xFFFFFFFF) else min(n, resto)) / taxa
        else:
            f.seek(n + (n & 1), 1)
    return None


def _dur_mp3(f, size):
    h = f.read(10)
    ini = 0
    if h[:3] == b"ID3" and len(h) == 10:
        ini = 10 + ((h[6] & 127) << 21 | (h[7] & 127) << 14 | (h[8] & 127) << 7 | (h[9] & 127)) + (10 if h[5] & 16 else 0)
    f.seek(ini)
    buf = f.read(65536)
    for i in range(len(buf) - 48):
        if buf[i] != 0xFF or buf[i + 1] & 0xE0 != 0xE0:
            continue
        b1, b2 = buf[i + 1], buf[i + 2]
        ver, camada, bri, sri = (b1 >> 3) & 3, (b1 >> 1) & 3, b2 >> 4, (b2 >> 2) & 3
        if ver == 1 or camada != 1 or bri in (0, 15) or sri == 3:
            continue
        kbps, sr = _BR[3 if ver == 3 else 2][bri], _SR[ver][sri]
        spf = 1152 if ver == 3 else 576
        mono = buf[i + 3] >> 6 == 3
        x = i + 4 + ((17 if mono else 32) if ver == 3 else (9 if mono else 17))
        if buf[x:x + 4] in (b"Xing", b"Info") and int.from_bytes(buf[x + 4:x + 8], "big") & 1:
            return int.from_bytes(buf[x + 8:x + 12], "big") * spf / sr
        if buf[i + 36:i + 40] == b"VBRI":
            return int.from_bytes(buf[i + 50:i + 54], "big") * spf / sr
        return (size - ini - i) * 8 / (kbps * 1000)
    return None


@lru_cache(maxsize=4096)
def _info(path, mtime_ns, size):
    """(duração em segundos ou None, marca do conteúdo). A marca não muda quando o arquivo é renomeado."""
    dur = None
    h = hashlib.sha256(str(size).encode())
    try:
        with open(path, "rb") as f:
            try:
                dur = (_dur_wav if path.lower().endswith(".wav") else _dur_mp3)(f, size)
            except (OSError, ValueError, IndexError, KeyError):
                dur = None
            f.seek(0)
            h.update(f.read(262144))
            if size > 524288:
                f.seek(-262144, 2)
                h.update(f.read())
    except OSError:
        return None, None
    return (round(dur, 1) if dur else None), h.hexdigest()[:24]


def info_arquivo(path):
    try:
        st = os.stat(path)
    except OSError:
        return None, None
    return _info(path, st.st_mtime_ns, st.st_size)


CHEIO_MIN = 40  # segundos: menos que isso é one-shot ou trecho, não um render do beat


def parse_name(name):
    m = KEY_RE.search(name)
    if not m:
        i = KEY_INI.match(name)
        if i and 60 <= int(i["b"]) <= 200:
            return int(i["b"]), i["k"].upper().replace("M", "m")
        b = re.search(r"\b(\d{2,3})\b", name)
        bpm = int(b.group(1)) if b and 60 <= int(b.group(1)) <= 200 else None
        return bpm, None
    bpm = int(m.group(1))
    return (bpm if 60 <= bpm <= 200 else None), m.group(2).upper().replace("M", "m") if m.group(2) else None


# BPM salvo no projeto do FL Studio (mesma leitura do 1CE Desktop)
@lru_cache(maxsize=512)
def flp_tempo(path, modified_ns, size):
    try:
        with open(path, "rb") as project:
            header = project.read(8)
            header_size = int.from_bytes(header[4:], "little")
            if header[:4] != b"FLhd" or not 6 <= header_size <= 1024:
                return None
            project.seek(8 + header_size)
            block = project.read(8)
            end = project.tell() + int.from_bytes(block[4:], "little")
            if block[:4] != b"FLdt" or len(block) != 8 or not project.tell() < end <= size:
                return None
            values = {}
            while project.tell() < end:
                event = project.read(1)[0]
                length = 1 if event < 64 else 2 if event < 128 else 4
                if event >= 192:
                    length = 0
                    for shift in range(0, 35, 7):
                        if project.tell() >= end:
                            return None
                        byte = project.read(1)[0]
                        length |= (byte & 127) << shift
                        if byte < 128:
                            break
                    else:
                        return None
                nxt = project.tell() + length
                if nxt > end:
                    return None
                if event in (66, 93, 156) and event not in values:
                    values[event] = int.from_bytes(project.read(length), "little")
                project.seek(nxt)
    except (OSError, IndexError):
        return None
    bpm = values[156] / 1000 if 156 in values else values[66] + values.get(93, 0) / 1000 if 66 in values else None
    if bpm is None or not 10 <= bpm <= 999:
        return None
    return f"{bpm:.3f}".rstrip("0").rstrip(".")


def bpm_do_flp(path):
    try:
        st = os.stat(path)
    except OSError:
        return None
    return flp_tempo(path, st.st_mtime_ns, st.st_size)


# ---------- leitura das pastas ----------
def _dentro_de(p, raiz):
    p, r = os.path.normcase(os.path.normpath(p)), os.path.normcase(os.path.normpath(raiz))
    return p == r or p.startswith(r.rstrip("\\/") + os.sep)


def export_pastas():
    """Pastas de destino do export (Projects e MP3), se o 1CE Desktop já foi configurado."""
    c = ler_json(EXPORT_CFG, {}) or {}
    out = {}
    for k, n in (("projectsFolder", "projetos"), ("mp3Folder", "mp3")):
        v = c.get(k)
        if isinstance(v, str) and os.path.isabs(v) and os.path.isdir(v):
            out[n] = os.path.normpath(v)
    return out


def raizes():
    """Pastas lidas: as escolhidas em Ajustes e, sozinha, a pasta Projects do export."""
    rs = [p for p in config()["pastas"] if os.path.isdir(p)]
    proj = export_pastas().get("projetos")
    if proj and not any(_dentro_de(proj, r) for r in rs):
        rs.append(proj)
    return rs


def raizes_drive():
    """Pastas escolhidas dentro do Google Drive (Google Drive para computador); veja gdrive.py."""
    return [p for p in config().get("drive") or [] if os.path.isdir(p)]


def _todas():
    """Pastas lidas, sem repetir as que estão dentro de outra, com a pasta do Drive que contém cada uma."""
    drive = raizes_drive()
    todas, vistos = [], set()
    for r in raizes() + drive:
        if os.path.normcase(os.path.normpath(r)) not in vistos:
            vistos.add(os.path.normcase(os.path.normpath(r)))
            todas.append(r)
    unicas = [r for r in todas if not any(o is not r and _dentro_de(r, o) and not _dentro_de(o, r) for o in todas)]
    return unicas, drive


def lugar(pasta):
    """Onde o beat está, em poucas palavras: a pasta do usuário (Desktop, Documents…) ou o disco."""
    if _dentro_de(pasta, HOME):
        rel = os.path.relpath(pasta, HOME).split(os.sep)[0]
        return rel if rel and rel != "." else "Home"
    return (os.path.splitdrive(pasta)[0] or pasta).upper()


def bid_de(pasta):
    return hashlib.md5(pasta.lower().encode()).hexdigest()[:10]


def _stems_em(d, files, dirs):
    mt = lambda p: os.path.getmtime(p) if os.path.exists(p) else 0
    zips = [os.path.join(d, f) for f in files if f.lower().endswith(".zip") and "stem" in f.lower()]
    if zips:
        return max(zips, key=mt)
    for x in dirs:
        if "stem" in x.lower():
            p = os.path.join(d, x)
            try:
                if sum(f.lower().endswith(AUDIO) for f in os.listdir(p)) > 1:
                    return p
            except OSError:
                pass
    return None


def _mp3s():
    """MP3 exportados por nome (o export manda o MP3 para uma pasta separada)."""
    d = export_pastas().get("mp3")
    if not d:
        return {}
    try:
        return {_chave(f): os.path.join(d, f) for f in os.listdir(d) if f.lower().endswith(AUDIO)}
    except OSError:
        return {}


_VERSAO = re.compile(r"v\d+|\d|alt|new|novo|old|edit|bounce|render|beat|instrumental|inst")
_RUIDO = re.compile(r"\d+|[a-g][#b]?|[a-g][#b]?m(?:in|aj)?|bpm|v\d+|beat|instrumental|inst|loop|e|and|the|de|da|do|of")


def _sem_versao(ch):
    ch = re.sub(r"(?<=[a-z])\d{1,2}\b", "", ch)  # "ganja1" -> "ganja"
    return " ".join(w for w in ch.split() if not _VERSAO.fullmatch(w))


def _toks(ch):
    return {w for w in ch.split() if not _RUIDO.fullmatch(w)}


def _mesmo_nome(ch, chaves):
    """O render tem o nome do projeto (ou de uma versão dele)?"""
    if ch in chaves or _sem_versao(ch) in {_sem_versao(c) for c in chaves}:
        return True
    t = _toks(ch)
    return bool(t) and any((t <= o or o <= t) for o in map(_toks, chaves) if o)


def _renders(d, files, folder, flps):
    """Renders da pasta, do mais novo ao mais antigo, com o que for preciso para separar beat e música."""
    rs = []
    for f in files:
        if f.lower().endswith(AUDIO):
            try:
                st = os.stat(os.path.join(d, f))
            except OSError:
                continue
            dc = dicas(f)
            rs.append({"n": f, "chave": _chave(f.replace("_", " ")), "voz": dc["musica"] and not dc["acapella"],
                       "acapella": dc["acapella"], "m": st.st_mtime, "fp": None, "dur": None})
    rs.sort(key=lambda r: r["m"], reverse=True)
    if len(rs) >= 2 or any(r["voz"] or r["acapella"] for r in rs):
        for r in rs:
            r["dur"], r["fp"] = info_arquivo(os.path.join(d, r["n"]))
    # export separado do FL ("projeto_Kick.wav", "projeto_3.wav"): faixas do beat, não versões dele.
    # Um "projeto_2" sozinho é só outra versão; "_v2" também.
    pref = [p.lower() + "_" for p in [folder] + [sem_ext(x) for x in flps]]
    wav = [r for r in rs if r["n"].lower().endswith(".wav") and "_" in r["n"]]
    grupos = Counter(sem_ext(r["n"]).split("_", 1)[0].lower() for r in wav)
    for r in rs:
        base = sem_ext(r["n"]).lower()
        fim = base.rsplit("_", 1)[-1]
        r["parte"] = r in wav and not re.fullmatch(r"v\d+", fim) and (
            grupos[base.split("_", 1)[0]] >= 3 or (any(base.startswith(p) for p in pref) and not fim.isdigit()))
        r["curto"] = r["dur"] is not None and r["dur"] < CHEIO_MIN
    return rs


def scan():
    """Lê as pastas. Cada beat sai 'cru' (todos os renders); _aplicar() escolhe o áudio do beat com as respostas da Review."""
    out = {}
    mp3s = None
    raizes_, drive = _todas()
    for root in raizes_:
        origem = os.path.splitdrive(root)[0] or root
        for d, dirs, files in os.walk(root):
            todos = list(dirs)
            dirs[:] = [x for x in dirs if x.lower() not in SKIP]
            flps = [f for f in files if f.lower().endswith(".flp")]
            if not flps:
                continue
            folder = os.path.basename(d)
            try:
                flp = max(flps, key=lambda f: os.path.getmtime(os.path.join(d, f)))
                mtime = os.path.getmtime(os.path.join(d, flp))
            except OSError:
                continue
            rs = _renders(d, files, folder, flps)
            bpm, key = parse_name(folder)
            collab = re.findall(r"@[\w.]+", folder)
            bid = bid_de(d)
            nuvem = next((r for r in drive if _dentro_de(d, r)), None)
            fora = None
            if not rs:
                if mp3s is None:
                    mp3s = _mp3s()
                fora = mp3s.get(_chave(folder)) or mp3s.get(_chave(flp))
            out[bid] = {
                "id": bid, "nome": folder, "pasta": d,
                "lugar": (os.path.basename(nuvem.rstrip("\\/")) or "Google Drive") if nuvem else lugar(d),
                "origem": "Google Drive" if nuvem else "PC" if origem.upper() == "C:" else f"Drive {origem.upper()}",
                "nuvem": "drive" if nuvem else None,
                "bpm": bpm, "tom": key, "collab": collab,
                "data": time.strftime("%Y-%m-%d", time.localtime(mtime)), "mt": mtime,
                "flp": os.path.join(d, flp), "flps": len(flps),
                "stems": _stems_em(d, files, todos),
                "_rs": rs, "_fora": fora,
                "_chaves": {_chave(x.replace("_", " ")) for x in [folder, *flps]},
                "_voz": any(tem_voz(x) for x in [folder, *flps]),
            }
    return out


def _aplicar(cru, dec):
    """Escolhe o render do beat. Na dúvida, não chuta em silêncio: marca a pasta para a Review › Songs.
    dec: respostas salvas (chave 'pcr:<marca>' -> {'r': 'mesmo'|'musica'|'nada', ...})."""
    b = {k: v for k, v in cru.items() if not k.startswith("_")}
    d = cru["pasta"]
    usaveis, musicas = [], []
    for r in cru["_rs"]:
        resp = (dec.get("pcr:" + r["fp"]) or {}) if r["fp"] else {}
        if resp.get("r") == "musica":
            musicas.append({"nome": r["n"], "fp": r["fp"], "artista": resp.get("artista") or sem_dicas(r["n"])[1]})
        elif resp.get("r") == "mesmo":
            usaveis.append({**r, "certo": True})
        elif not resp and not (r["acapella"] or r["parte"] or r["curto"]):
            usaveis.append({**r, "certo": False})
    livres = [r for r in usaveis if not r["certo"]]
    extra = lambda r: r["voz"] and not cru["_voz"]  # "ft"/"vocals" no render, mas não no projeto
    certos = [r for r in usaveis if r["certo"]] or [r for r in livres if r["chave"] in cru["_chaves"] and not extra(r)]
    principal = certos[0] if certos else next((r for r in livres if not extra(r)), None)
    seguro = bool(certos)
    ok = set(cru["_chaves"]) | ({principal["chave"]} if principal else set())
    duvidas = [r for r in livres if r is not principal and r["fp"] and (extra(r) or not _mesmo_nome(r["chave"], ok))]
    incerto = bool(principal and not seguro and duvidas)
    if incerto:
        duvidas.insert(0, principal)
    fora_d = {r["n"] for r in duvidas if r is not principal}
    nomes_beat = [r["n"] for r in usaveis if r["n"] not in fora_d] if principal else []
    if principal:
        nomes_beat.remove(principal["n"])
        nomes_beat.insert(0, principal["n"])
    fora = cru["_fora"]
    b.update({
        "audio": os.path.join(d, principal["n"]) if principal else fora,
        "renders": nomes_beat[:12] or ([os.path.basename(fora)] if fora else []),
        "audios": len(nomes_beat) or int(bool(fora)),
        "musicas": musicas,
        "perguntas": [{"nome": r["n"], "fp": r["fp"], "voz": r["voz"], "dur": r["dur"], "principal": r is principal,
                       "artista": sem_dicas(r["n"])[1] if r["voz"] else None} for r in duvidas],
        "incerto": incerto,
    })
    return b


def decisoes():
    return guarda.ler(MUSICAS, {})


CACHE = {"beats": {}, "cru": {}, "t": 0}
LOCK = threading.Lock()
VARRE = threading.Lock()  # uma leitura das pastas por vez; enquanto ela roda, quem só quer os beats usa a anterior


def beats(force=False):
    if force or not CACHE["cru"]:
        with VARRE:
            if force or not CACHE["cru"]:
                cru = scan()
                with LOCK:
                    CACHE.update(cru=cru, t=time.time(), beats={})
                    _TAGS["v"] = None
    with LOCK:
        if not CACHE["beats"] and CACHE["cru"]:
            dec = decisoes()
            CACHE["beats"] = {bid: _aplicar(c, dec) for bid, c in CACHE["cru"].items()}
        return CACHE["beats"]


def _pai_app(pasta):
    """Nome da pasta que contém o projeto, para o Claude/ChatGPT agrupar. Some quando é a pasta do
    usuário do Windows (o nome dela é o usuário) ou a raiz de um disco."""
    pai = os.path.dirname(os.path.normpath(pasta))
    nome = os.path.basename(pai)
    casa = os.path.normcase(os.path.normpath(HOME))
    if (not nome or os.path.normcase(pai) == casa or nome.lower() == os.path.basename(casa).lower()
            or os.path.splitdrive(pai)[1] in ("", os.sep, "/")):
        return None
    return nome


def projetos_app(force=False):
    """Projetos FL deste PC para os pedidos de export do Claude/ChatGPT (só para o app nativo; o
    caminho não sai do PC: o app troca cada um por uma chave opaca). Mais recentes primeiro."""
    lista = [{"pasta": b["pasta"], "nome": b["nome"], "pai": _pai_app(b["pasta"]), "bpm": b.get("bpm"),
              "modificado": b.get("mt") or 0, "audio": bool(b.get("audio"))}
             for b in beats(force).values() if b.get("pasta")]
    lista.sort(key=lambda p: p["modificado"], reverse=True)
    return lista[:2000]


def reaplicar():
    """Depois de uma resposta na Review: escolhe de novo o áudio de cada beat, sem ler as pastas outra vez."""
    with LOCK:
        CACHE["beats"] = {}
    return beats()


def render_de(bid, nome):
    """Caminho de um render da pasta do beat, só se o nome for de um render que a leitura encontrou."""
    beats()
    c = CACHE["cru"].get(bid)
    if not c or not nome or nome not in {r["n"] for r in c["_rs"]}:
        return None
    p = os.path.join(c["pasta"], nome)
    return p if os.path.isfile(p) else None


def publico(b):
    """O que vai para o navegador (sem caminhos de stems)."""
    x = {k: b.get(k) for k in ("id", "nome", "pasta", "lugar", "origem", "nuvem", "bpm", "tom", "collab", "data", "audio", "audios")}
    x["collab"] = [c for c in b["collab"] if c.lower() not in {t.lower() for t in tags()}]
    x["stems"] = bool(b.get("stems"))
    x["musicas"] = [{"nome": m["nome"], "artista": m["artista"]} for m in b.get("musicas") or []]
    x["perguntas"] = len(b.get("perguntas") or [])
    x["incerto"] = bool(b.get("incerto"))
    return x
