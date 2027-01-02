# Lista única da aba Beats: os beats reais do usuário em cada lugar onde estão.
# Fixos: as pastas deste PC e a conta 1CE. Provedores (Samply, Google Drive e outros) entram quando o usuário adiciona.
# O Google Drive entra por pastas (Google Drive para computador) e/ou por arquivos escolhidos pela conta 1CE.
# Um mesmo beat em vários lugares vira uma linha só, com um selo por lugar. Tudo aqui só lê.
# Com o Traktrain conectado, cada beat também diz se está lá ("tem", "possivel" ou "falta").
# A última lista pronta fica em dados/acervo.json (T247): a aba abre com ela enquanto os lugares são lidos de novo.
# Cada beat diz em stems_st se já tem stems ou se conseguiria exportar (T248). Os projetos são conferidos em segundo
# plano (projetos.py): a lista não espera, e quem ainda não tem resposta vai com o motivo "verificando".
import difflib, hashlib, json, os, re, sys, threading, time, unicodedata
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import quote

import biblioteca as bib
import contas, gdrive, gdrive_conta, guarda, projetos, sessao, stems
import servicos as sv

AUDIO_TIPO = {".wav": "audio/wav", ".mp3": "audio/mpeg", ".flac": "audio/flac", ".m4a": "audio/mp4",
              ".aac": "audio/aac", ".aif": "audio/aiff", ".aiff": "audio/aiff", ".ogg": "audio/ogg", ".opus": "audio/ogg"}


def tipo_audio(nome, enviado=None):
    if enviado and enviado.split(";")[0].strip().lower().startswith("audio/"):
        return enviado
    return AUDIO_TIPO.get(os.path.splitext(nome or "")[1].lower(), "audio/mpeg")


def _data(v):
    """created_at da 1CE (ISO) ou timeCreated do Samply (segundos ou milissegundos) em AAAA-MM-DD."""
    if isinstance(v, str) and len(v) >= 10:
        return v[:10]
    if isinstance(v, (int, float)) and v > 0:
        return time.strftime("%Y-%m-%d", time.localtime(v / 1000 if v > 1e11 else v))
    return ""


def _novo(id_, nome, data, ouvir=None):
    bpm, tom = bib.parse_name(nome)
    return {"id": id_, "nome": nome, "bpm": bpm, "tom": tom, "data": data, "collab": [],
            "local": None, "ouvir": ouvir, "locais": []}


def _solta(m, data, ouvir, loc):
    """Música com voz sem o beat dela na lista: linha própria, com o selo "Song"."""
    return {**_novo("m-" + m["id"], m["nome"], data, ouvir), "audio": bool(ouvir), "stems": False, "locais": [loc],
            "musica": True, "artista": m.get("artista")}


# ---------- comparação com o Traktrain ----------
# bib.norm() tira a assinatura do produtor, mas não o BPM nem o tom: "MILK 140 Am @tag" não é igual a "Milk".
# Por isso, depois dela, compara também só o título. Na dúvida sai "possivel", nunca "falta".
TT_COMUM = set("free type beat beats instrumental inst prod loop untitled new novo project projeto version versao bounce "
               "the and of in on my de da do e o a".split())

TT_BEMOL = {"db": "c#", "eb": "d#", "gb": "f#", "ab": "g#", "bb": "a#"}


def _tom(v):
    """Um tom escrito de qualquer jeito ("A minor", "Amin", "Am") em "am"; None se não der para entender."""
    m = re.fullmatch(r"([a-g][#b]?)(m|min|maj)?", bib.notas(v or "").lower().replace(" ", ""))
    return TT_BEMOL.get(m[1], m[1]) + ("m" if (m[2] or "maj") != "maj" else "") if m else None


class _Nome:
    """Um nome aberto em título, BPM e tom, pronto para comparar."""

    def __init__(self, bruto, bpm=None, tom=None):
        import nomes
        titulo, b, k, _ = nomes._partes(bruto)
        b = round(float(b)) if b else None
        if b and bpm and b != bpm and not k:
            titulo, b = f"{titulo} {b}", bpm  # o BPM é outro: o número faz parte do título ("Level 99")
        s = unicodedata.normalize("NFKD", bib.norm(titulo)).lower()
        self.toks = "".join(c for c in s if not unicodedata.combining(c)).split()
        self.titulo = " ".join(self.toks)
        self.bpm, self.tom = b or bpm, _tom(k or tom)
        self.proprio = any(t not in TT_COMUM for t in self.toks)  # "untitled 140" não identifica um beat
        self.fortes = [t for t in self.toks if t not in TT_COMUM] or self.toks
        self.letras = "".join(t for t in self.fortes if not re.fullmatch(r"v?\d+", t) and t not in TT_COMUM)
        self.pares = {self.letras[i:i + 2] for i in range(len(self.letras) - 1)}


def _conflito(a, b):
    return bool((a.bpm and b.bpm and a.bpm != b.bpm) or (a.tom and b.tom and a.tom != b.tom))


def _parecido(a, b):
    """0 (nada a ver) até 1 (mesmo título)."""
    if a.titulo == b.titulo:
        return 1.0
    fa, fb = set(a.fortes), set(b.fortes)
    if fa == fb or (a.letras and a.letras == b.letras):
        return 0.95
    menor, maior = (a, b) if len(fa) <= len(fb) else (b, a)
    if set(menor.fortes) < set(maior.fortes) and (
            len(menor.letras) > 1 or not menor.letras.isascii() or menor.fortes[0] == maior.fortes[0]):
        return 0.9
    if len(fa & fb) / len(fa | fb) >= 0.6:
        return 0.85
    if min(len(a.letras), len(b.letras)) < 3:
        return 0
    m = difflib.SequenceMatcher(None, a.letras, b.letras, autojunk=False)
    if m.real_quick_ratio() < 0.82 or m.quick_ratio() < 0.82:  # limites de cima, bem mais rápidos que a conta inteira
        return 0
    r = m.ratio()
    return r * 0.9 if r >= 0.82 else 0


def _sem_resposta(it, dec):
    """O nome sugere música com voz e a Review ainda não tem a resposta: fica fora da conta."""
    for l in it["locais"]:
        k = {"samply": "samply:%s" % l.get("fid"), "drive": "gd:%s" % l.get("gd"), "onece": "1ce:%s" % l.get("id")}.get(l["tipo"])
        if (dec.get(k) or {}).get("r") == "mesmo":
            return False
    return bib.sinal(it["nome"]) == "musica" if it["local"] else bib.tem_voz(it["nome"])


def _poe_traktrain(faixas, itens, brutos, acha, junta, musicas, dec):
    """Põe o selo do Traktrain nos beats que estão lá e o resultado da comparação em todos. Volta (músicas, fora)."""
    linhas = [(it, [_Nome(n, it["bpm"], it["tom"]) for n in dict.fromkeys(brutos[it["id"]])]) for it in itens]
    por_titulo = {}
    for it, ns in linhas:
        for n in ns:
            if n.proprio and n.bpm:
                por_titulo.setdefault((n.titulo, n.bpm), []).append((it, n))
    la, novas, musicas_la = [], [], []
    for f in faixas:
        n = _Nome(f["titulo"], f["bpm"], f["tom"])
        la.append((f, n))
        loc = {"tipo": "traktrain", "id": f["id"], "titulo": f["titulo"], "status": f["status"]}
        k = bib.norm(f["titulo"])
        it = acha([k])
        if not it and k and k in musicas:
            musicas_la.append((f, loc))
            continue
        if not it and n.proprio and n.bpm:
            donos = {id(i): i for i, m in por_titulo.get((n.titulo, n.bpm), []) if not _conflito(n, m)}
            it = next(iter(donos.values())) if len(donos) == 1 else None
        if it:
            it["locais"].append(loc)
            it["traktrain"] = {"st": "tem"}
        else:
            novas.append((f, n, k, loc))

    # os que sobraram: procura parecidos só entre os que dividem uma palavra ou parte das letras
    por_tok, por_par = {}, {}
    for i, (_, n) in enumerate(la):
        for t in set(n.fortes):
            por_tok.setdefault(t, set()).add(i)
        for p in n.pares:
            por_par.setdefault(p, []).append(i)
    fora = 0
    for it, ns in linhas:
        if it.get("traktrain"):
            continue
        ns = [n for n in ns if n.titulo]
        if not ns or _sem_resposta(it, dec):
            fora += 1
            continue
        notas = {}
        for n in ns:
            comuns = Counter(i for p in n.pares for i in por_par.get(p, ()))
            perto = {i for i, c in comuns.items() if 2 * c >= 0.35 * (len(n.pares) + len(la[i][1].pares))}
            for i in perto.union(*(por_tok.get(t, ()) for t in n.fortes)):
                s = _parecido(n, la[i][1])
                if s:
                    s += (0.05 if n.bpm and n.bpm == la[i][1].bpm else 0) - (0.05 if _conflito(n, la[i][1]) else 0)
                    notas[i] = max(notas.get(i, 0), s)
        melhores = sorted(notas, key=lambda i: (-notas[i], la[i][0]["titulo"]))
        achados = list(dict.fromkeys(la[i][0]["titulo"] for i in melhores))[:3]
        it["traktrain"] = {"st": "possivel", "nomes": achados} if achados else {"st": "falta"}

    # os que só existem lá entram depois, para não servirem de par para eles mesmos
    for f, n, k, loc in novas:
        it = acha([k])
        if it:
            it["locais"].append(loc)
            continue
        it = {**_novo("t-" + f["id"], f["titulo"] or "(untitled)", ""), "audio": False, "stems": False, "locais": [loc],
              "traktrain": {"st": "tem"}}
        it.update(bpm=f["bpm"] or it["bpm"], tom=it["tom"] or bib.notas(f["tom"] or "") or None)
        itens.append(it)
        junta([k], it)
    return musicas_la, fora


# ---------- leitura de cada lugar ----------
# Só o que a lista usa sai daqui (e vai para o arquivo): nada de chave, token ou link assinado.
CAMPOS = {"onece": ("id", "title", "audio_name", "audio_file_id", "stems_file_id", "track_type", "base_beat_id",
                    "artist_name", "created_at"),
          "samply": ("pid", "fid", "projeto", "nome", "titulo", "caminho", "criado"),
          "drive": ("id", "nome", "mod"), "traktrain": ("id", "titulo", "status", "bpm", "tom")}
DRIVE_FORA = "Your Google Drive folders are not reachable. Is Google Drive for desktop running and signed in?"


def _so(fonte, itens):
    return [{k: x.get(k) for k in CAMPOS[fonte]} for x in itens]


def _linha_pc(b):
    p = bib.publico(b)
    return {"id": b["id"], "nome": b["nome"], "pasta": b["pasta"], "lugar": b.get("lugar") or b["origem"],
            "nuvem": b.get("nuvem"), "data": b["data"], "renders": b.get("renders") or [], "bpm": p["bpm"], "tom": p["tom"],
            "collab": p["collab"], "audio": bool(p["audio"]), "stems": p["stems"], "musicas": p["musicas"],
            "st": projetos.sai(motivo="varios_flp" if b["flps"] > 1 else "verificando")}


def _le_pc(antes):
    bs = bib.beats(force=True)
    v = [_linha_pc(b) for b in bs.values()]
    # quem já tem stems não precisa da resposta
    projetos.comeca({b["id"]: bs[b["id"]]["flp"] for b in v if _espera(b["st"]) and not b["stems"]}, _completa)
    if not gdrive.pastas() or bib.raizes_drive():
        return {"v": v, "pastas": len(bib.raizes())}
    # o app do Google Drive ainda não abriu: os beats de lá continuam na lista, sem áudio para tocar nem projeto para ler
    v += [{**b, "audio": False, "fora": True, "st": projetos.sai(motivo="ilegivel")} for b in (antes or {}).get("v", []) if b["nuvem"] == "drive"]
    return {"v": v, "pastas": len(bib.raizes()), "erro": DRIVE_FORA}


def _le_drive(antes):
    if not sessao.ativa() or not gdrive_conta.status(fresco=True)["conectado"]:
        return None
    return {"v": _so("drive", [a for a in gdrive_conta.arquivos(fresco=True) if a["audio"]])}


def _le_onece(antes):
    return {"v": _so("onece", sv.onece_beats(fresco=True))} if contas.ler("onece") else None


def _le_samply(antes):
    if not contas.ler("samply"):
        return None
    tinha, falhas = {}, {}
    for f in (antes or {}).get("v", []):
        tinha.setdefault(f["pid"], []).append(f)
    r = {"v": _so("samply", sv.samply_catalogo(fresco=True, antes=tinha, falhas=falhas))}
    if falhas:
        n = len(falhas)
        r["erro"] = f"{n} project{'s' if n > 1 else ''} did not load. {next(iter(falhas.values()))}"
    return r


def _le_traktrain(antes):
    if not contas.ler("traktrain"):
        return None
    r = sv.traktrain_beats()  # com os 10 minutos de descanso de sempre: a conta de lá tem um limite por mês
    return {"v": _so("traktrain", r["beats"]), "aviso": r["aviso"]}


LEITURAS = {"pc": _le_pc, "drive": _le_drive, "onece": _le_onece, "samply": _le_samply, "traktrain": _le_traktrain}


def _le(fonte, antes):
    """A leitura de agora ou None (não conectado). Falhou: a última boa deste lugar, com o erro junto."""
    if fonte == "pc":
        return _le_pc(antes)
    try:
        return LEITURAS[fonte](antes)
    except sv.ErroServico as e:
        erro, codigo = str(e), e.codigo
    except Exception as e:  # uma resposta estranha de um lugar não derruba a lista dos outros
        print(f"leitura de {fonte}: {type(e).__name__}", file=sys.stderr, flush=True)
        erro, codigo = "The answer could not be read. Try again in a minute.", None
    return {"v": [], **(antes or {}), "erro": erro, "codigo": codigo}


def _erro_de(r):
    return {"erro": r["erro"]} if r.get("erro") else {}


def _le_tudo(antes):
    """Os lugares ao mesmo tempo. Dentro de cada um vale o limite dele (4 projetos do Samply por vez, as pausas do Traktrain)."""
    with ThreadPoolExecutor(len(LEITURAS)) as ex:
        feitas = {f: ex.submit(_le, f, antes.get(f)) for f in LEITURAS}
        lidas = {f: x.result() for f, x in feitas.items()}
    return {f: r for f, r in lidas.items() if r}


# ---------- a lista salva ----------
ARQ = os.path.join(bib.DADOS, "acervo.json")
VERSAO = 1  # sobe quando o formato do arquivo muda: o antigo é ignorado e a próxima leitura refaz
_uma = threading.Lock()  # uma leitura de verdade por vez
_arq = threading.RLock()  # o arquivo e o número abaixo
_g = 0  # sobe quando uma conta ou pasta sai ou troca: a leitura que estava no meio não é guardada
_ultima = {"ini": 0, "g": -1, "r": None}


def _donos():
    """De quem é a lista: a conta 1CE (sem o e-mail à mostra) e a ligação atual de cada serviço."""
    r = contas.resumo()
    o = r["onece"]
    email = str(o.get("email") or "").strip().lower()
    return {"onece": hashlib.sha256(email.encode()).hexdigest()[:16] if email else o["desde"],
            "samply": r["samply"]["desde"], "traktrain": r["traktrain"]["desde"]}


def _guardada():
    """O arquivo, só com o que ainda está conectado. None: não há, está danificado ou é de outra conta 1CE."""
    try:
        return _confere(bib.ler_json(ARQ, None))
    except (KeyError, TypeError, ValueError, AttributeError):  # abriu, mas não tem a forma esperada
        return None


def _confere(d):
    tipos = {"v": int, "lido": int, "donos": dict, "cru": dict, "beats": list, "fontes": dict}
    if not isinstance(d, dict) or not all(isinstance(d.get(k), t) for k, t in tipos.items()) or d["v"] != VERSAO:
        return None
    cru, donos = d["cru"], _donos()
    if d["donos"].get("onece") != donos["onece"] or not isinstance(cru.get("pc"), dict):
        return None
    saiu = [f for f in ("samply", "traktrain") if f in cru and d["donos"].get(f) != donos[f]]
    for f in saiu:
        del cru[f]
    pastas = gdrive.pastas()
    fica = [b for b in cru["pc"]["v"] if b["nuvem"] != "drive" or any(bib._dentro_de(b["pasta"], p) for p in pastas)]
    if saiu or len(fica) != len(cru["pc"]["v"]):
        cru["pc"]["v"] = fica
        d.update(_monta(cru), donos=donos)
    return d


def _gravar(cru, r, donos):
    # direto, sem indentar: é um cache e pode ter milhares de beats
    d = {"v": VERSAO, "donos": donos, **r, "cru": cru}
    guarda.escrever(ARQ, json.dumps(d, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))


def _apagar():
    for p in [ARQ, *guarda._sobras(ARQ)]:
        try:
            guarda._insistir(lambda: os.remove(p))
        except FileNotFoundError:
            pass


def esquecer(fonte=None, item=None):
    """Um serviço saiu (ou só um arquivo dele): os itens dele saem da lista salva antes da resposta ao usuário.
    Com a conta 1CE, sai a lista inteira. Sem `fonte`: só confere as pastas do Google Drive que ainda valem."""
    global _g
    with _arq:
        _g += 1
        try:
            d = None if fonte == "onece" else _guardada()
            if not d:
                return _apagar()
            cru = d["cru"]
            if item and fonte in cru:
                cru[fonte]["v"] = [x for x in cru[fonte]["v"] if x["id"] != item]
            else:
                cru.pop(fonte, None)
            _gravar(cru, {**_monta(cru), "lido": d["lido"]}, _donos())
        except OSError as e:  # arquivo preso por outro programa: _guardada() não aceita o que é de outra conta
            print(f"lista salva de beats não atualizada: {e}", file=sys.stderr, flush=True)


contas.AO_MUDAR.append(esquecer)


# ---------- stems: a checagem dos projetos ----------
ORDEM = ["confirmado", "provavel", "verificando", "duvida", "varios_flp", "ilegivel", "sem_lista_plugins", "falta"]
_vista = ([], {})  # as linhas da última lista devolvida e a resposta que cada projeto deste PC tinha nela


def _espera(x):
    return x["motivo"] == "verificando"


def _stems_st(it, st, com=(), votos=None):
    """st: {id do beat neste PC: resposta de projetos.py}; com: os ids que têm stems; votos: os da Review > Stems."""
    ids = [l["id"] for l in it["locais"] if l.get("caminho")]
    meus = [i for i in ids if i in com]
    onde = ["pc"] * bool(meus) + ["onece"] * any(l["tipo"] == "onece" and l["stems"] for l in it["locais"])
    if onde:
        v = {(votos.get(i) or {}).get("v") for i in meus}
        return {**projetos.sai("tem"), "onde": onde, "voto": "ok" if "ok" in v else "no" if v == {"no"} else None}
    # várias cópias do mesmo beat: vale a melhor; "falta" só quando falta em todas
    x = min((st[i] for i in ids), key=lambda x: ORDEM.index(x["st"] or x["motivo"]), default=projetos.sai(motivo="sem_projeto"))
    return {**x, "onde": [], "voto": None}


def _poe_st(cru):
    """As respostas que já saíram entram nas linhas. Diz se entrou alguma."""
    feitos = projetos.estados()
    novas = [b for b in cru["pc"]["v"] if _espera(b["st"]) and b["id"] in feitos]
    for b in novas:
        b["st"] = feitos[b["id"]]
    return bool(novas)


def _completa():
    """A checagem acabou: as respostas entram também na lista salva."""
    with _arq:
        d = _guardada()
        if d and _poe_st(d["cru"]):
            try:
                _gravar(d["cru"], {**_monta(d["cru"]), "lido": d["lido"]}, d["donos"])
            except OSError as e:
                print(f"lista salva de beats não atualizada: {e}", file=sys.stderr, flush=True)


def checagem():
    """As respostas de agora para a última lista devolvida e quantos beats ainda esperam. Só da memória."""
    beats, st = _vista
    st = {**st, **projetos.estados()}
    todas = {it["id"]: _stems_st(it, st) if _espera(it["stems_st"]) else it["stems_st"] for it in beats}
    prontas = {i: x for i, x in todas.items() if not _espera(x)}
    return {"stems": prontas, "verificando": len(todas) - len(prontas)}


def _mostra(r, cru):
    global _vista
    _vista = r["beats"], {b["id"]: b["st"] for b in cru["pc"]["v"]}
    return r


def salva():
    """A última lista pronta guardada no disco, na hora: não chama a rede nem lê as pastas."""
    with _arq:
        d = _guardada()
    return _mostra({k: d[k] for k in ("beats", "fontes", "lido")}, d["cru"]) if d else {"beats": None}


def lista():
    """Lê tudo de verdade, guarda e devolve {beats, fontes, lido}. `lido`: quando esta leitura começou (epoch, segundos)."""
    chegou = time.monotonic()
    with _uma:
        if _ultima["ini"] > chegou and _ultima["g"] == _g:
            return _ultima["r"]  # a leitura que acabou agora começou depois deste pedido: serve para ele também
        for _ in range(3):
            ini, lido = time.monotonic(), int(time.time())
            with _arq:
                g, donos = _g, _donos()
                antes = (_guardada() or {}).get("cru") or {}
            cru = _le_tudo(antes)
            _poe_st(cru)
            r = {**_monta(cru), "lido": lido}
            with _arq:
                if g == _g and donos == _donos():
                    if projetos.terminou() and _poe_st(cru):  # acabou enquanto a lista era montada
                        r = {**_monta(cru), "lido": lido}
                    _ultima.update(ini=ini, g=g, r=r)
                    try:
                        _gravar(cru, r, donos)
                    except OSError as e:
                        print(f"lista de beats não guardada: {e}", file=sys.stderr, flush=True)
                    break
            # uma conta saiu ou trocou no meio: lê de novo, já com as contas de agora
        return _mostra(r, cru)


# ---------- junção ----------
def _monta(cru):
    """Junta as leituras, sempre na mesma ordem: este PC, Google Drive, 1CE, Samply e Traktrain. Não lê nada da rede."""
    itens, por_chave, por_local, por_onece = [], {}, {}, {}
    brutos = {}  # id da linha -> todos os nomes do beat, como estão em cada lugar
    fontes = {}
    dec = bib.decisoes()
    soltas = []  # músicas com voz de outros lugares: entram embaixo do beat delas no fim

    def musica_de(chave):
        r = dec.get(chave) or {}
        return r if r.get("r") == "musica" else None

    def base_row(base):
        if not base:
            return None
        tipo, ident = base.split(":", 1)
        return por_local.get(ident) if tipo == "pc" else por_onece.get(ident)

    def junta(chaves, it, nomes_=()):
        brutos.setdefault(it["id"], []).extend(n for n in nomes_ if n)
        for k in chaves:
            if k and k not in por_chave:
                por_chave[k] = it

    def acha(chaves):
        return next((por_chave[k] for k in chaves if k and k in por_chave), None)

    por_musica = {}  # nome da música -> linha do beat em que ela já está

    def poe_musica(it, nome, artista, lugar, ouvir):
        """A mesma música em vários lugares vira uma entrada só, com um selo por lugar."""
        k = bib.norm(nome)
        ms = it.setdefault("musicas", [])
        x = next((y for y in ms if bib.norm(y["nome"]) == k), None) if k else None
        if x:
            if lugar not in x["lugares"]:
                x["lugares"].append(lugar)
            x["artista"] = x.get("artista") or artista
            x["ouvir"] = x.get("ouvir") or ouvir
            return
        ms.append({"nome": nome, "artista": artista, "lugar": lugar, "lugares": [lugar], "ouvir": ouvir})
        if k:
            por_musica.setdefault(k, it)

    # 1. este PC (pastas de Ajustes e a pasta Projects do export) e as pastas do Google Drive para computador
    pc = sorted(cru["pc"]["v"], key=lambda b: b["data"], reverse=True)
    for b in pc:
        loc = {"tipo": b["nuvem"] or "pc", "lugar": b["lugar"], "caminho": b["pasta"], "id": b["id"]}
        chaves = [bib.norm(b["nome"]), *[bib.norm(r) for r in b["renders"]]]
        it = acha(chaves[:1])
        if it and it["local"]:
            it["locais"].append(loc)
        else:
            it = {**_novo(b["id"], b["nome"], b["data"]), "bpm": b["bpm"], "tom": b["tom"], "collab": b["collab"],
                  "local": b["id"], "audio": b["audio"], "stems": b["stems"], "locais": [loc]}
            itens.append(it)
        junta(chaves, it, [b["nome"], *b["renders"]])
        por_local[b["id"]] = it
        for m in b["musicas"]:
            poe_musica(it, bib.sem_ext(m["nome"]), m.get("artista"), "PC",
                       None if b.get("fora") else f"/audio?id={b['id']}&r={quote(m['nome'])}")
    na_nuvem = sum(1 for b in pc if b["nuvem"] == "drive")
    fontes["pc"] = {"n": len(pc) - na_nuvem, "pastas": cru["pc"]["pastas"]}
    if gdrive.pastas():
        fontes["drive"] = {"n": na_nuvem, "pastas": len(gdrive.pastas()), **_erro_de(cru["pc"])}

    # 1b. arquivos do Google Drive escolhidos pela conta 1CE (sem o app do Drive); ZIPs não viram beat
    if cru.get("drive"):
        arqs = cru["drive"]["v"]
        for a in arqs:
            titulo = bib.sem_ext(a["nome"])
            chaves = [bib.norm(titulo)]
            ouvir = f"/api/acervo/ouvir?gd={quote(a['id'])}&n={quote(a['nome'])}"
            loc = {"tipo": "drive", "gd": a["id"], "nome": a["nome"]}
            r = musica_de("gd:" + a["id"])
            if r:
                soltas.append(({"id": "g-" + a["id"], "nome": titulo, "artista": r.get("artista")}, r.get("base"),
                               _data(a["mod"]), ouvir, loc, "Google Drive"))
                continue
            it = acha(chaves)
            if it and not any(l.get("gd") for l in it["locais"]):
                it["locais"].append(loc)
                if not (it.get("local") and it.get("audio")):
                    it.setdefault("ouvir_remoto", ouvir)
            elif not it:
                it = {**_novo("g-" + a["id"], titulo, _data(a["mod"]), ouvir), "audio": True, "stems": False, "locais": [loc]}
                itens.append(it)
            junta(chaves, it, [titulo])
        fd = fontes.get("drive") or {"n": 0}
        fontes["drive"] = {**fd, "n": fd["n"] + len(arqs), "arquivos": len(arqs)}
        if cru["drive"].get("erro"):
            fontes["drive"]["erro"] = f"Files picked through 1CE: {cru['drive']['erro']}"

    # 2. biblioteca da conta 1CE
    if cru.get("onece"):
        beats = cru["onece"]["v"]
        for x in beats:
            titulo = (x.get("title") or "").strip() or bib.sem_ext(x.get("audio_name") or "") or "(untitled)"
            chaves = [bib.norm(titulo), bib.norm(x.get("audio_name") or "")]
            ouvir = f"/api/acervo/ouvir?o={int(x['audio_file_id'])}&n={quote(x.get('audio_name') or '')}" \
                if x.get("audio_file_id") else None
            loc = {"tipo": "onece", "id": x["id"], "stems": bool(x.get("stems_file_id")), "titulo": titulo}
            r = musica_de("1ce:" + str(x["id"]))
            if sv.tipo_1ce(x) == "song" or r:
                base = ("1ce:" + str(x["base_beat_id"])) if x.get("base_beat_id") else (r or {}).get("base")
                soltas.append(({"id": "o-" + str(x["id"]), "nome": titulo,
                                "artista": x.get("artist_name") or (r or {}).get("artista")},
                               base, _data(x.get("created_at")), ouvir, loc, "1CE"))
                continue
            it = acha(chaves)
            if it and not any(l["tipo"] == "onece" for l in it["locais"]):
                it["locais"].append(loc)
                it.setdefault("ouvir_remoto", ouvir)
            elif not it:
                it = {**_novo("o-" + str(x["id"]), titulo, _data(x.get("created_at")), ouvir), "audio": bool(ouvir),
                      "stems": bool(x.get("stems_file_id")), "locais": [loc]}
                itens.append(it)
            junta(chaves, it, [titulo, x.get("audio_name")])
            por_onece.setdefault(str(x["id"]), it)
        fontes["onece"] = {"n": len(beats), **_erro_de(cru["onece"])}
    else:
        fontes["onece"] = {"conectado": False}

    # 3. provedores com chave (hoje: Samply)
    if cru.get("samply"):
        import nomes
        ligados = {fid: e.get("local") for fid, e in nomes.estado().items() if e.get("local")}
        faixas = [f for f in cru["samply"]["v"] if "stem" not in (f.get("caminho") or "").lower()]
        for f in faixas:
            chaves = [bib.norm(f["titulo"])]
            loc = {"tipo": "samply", "projeto": f["projeto"], "pid": f["pid"], "fid": f["fid"]}
            ouvir = f"/api/acervo/ouvir?pid={quote(f['pid'])}&fid={quote(f['fid'])}&n={quote(f['nome'])}"
            r = musica_de("samply:" + f["fid"])
            if r:
                soltas.append(({"id": "s-" + f["fid"], "nome": f["titulo"], "artista": r.get("artista")}, r.get("base"),
                               _data(f.get("criado")), ouvir, loc, "Samply"))
                continue
            it = por_local.get(ligados.get(f["fid"])) or acha(chaves)
            if it and not any(l["tipo"] == "samply" for l in it["locais"]):
                it["locais"].append(loc)
                it.setdefault("ouvir_remoto", ouvir)
            elif not it:
                it = {**_novo("s-" + f["fid"], f["titulo"], _data(f.get("criado")), ouvir), "audio": True,
                      "stems": False, "locais": [loc]}
                itens.append(it)
            junta(chaves, it, [f["titulo"]])
        fontes["samply"] = {"n": len(faixas), **_erro_de(cru["samply"])}

    # 4. Traktrain: só a lista de nomes. "falta" e "possivel" só saem quando a lista de agora veio inteira; com erro,
    # os que já estavam lá na última lista boa continuam com o selo e os outros ficam sem resultado
    if cru.get("traktrain"):
        t = cru["traktrain"]
        erro = t.get("erro")
        if t["v"] or not erro:
            musicas = {bib.norm(m["nome"]) for m, *_ in soltas} | set(por_musica)
            musicas_la, fora = _poe_traktrain(t["v"], itens, brutos, acha, junta, musicas, dec)
            for f, loc in musicas_la:
                soltas.append(({"id": "t-" + f["id"], "nome": f["titulo"]}, None, "", None, loc, "Traktrain"))
        if erro:
            for it in itens:
                if (it.get("traktrain") or {}).get("st") != "tem":
                    it.pop("traktrain", None)
            fontes["traktrain"] = {"n": len(t["v"]), "completo": False, "erro": erro, "codigo": t.get("codigo")}
        else:
            fontes["traktrain"] = {"n": len(t["v"]), "completo": True, "erro": None, "aviso": t["aviso"], "fora": fora,
                                   "status": dict(Counter(f["status"] for f in t["v"] if f["status"]))}

    # músicas com voz: embaixo do beat em que foram feitas (ou onde a mesma música já está); sem ele, numa linha própria
    linhas_soltas = {}
    for m, base, data, ouvir, loc, lugar in soltas:
        k = bib.norm(m["nome"])
        it = base_row(base) or (por_musica.get(k) if k else None)
        if it:
            poe_musica(it, m["nome"], m.get("artista"), lugar, ouvir)
        elif k and k in linhas_soltas:
            s = linhas_soltas[k]
            s["locais"].append(loc)
            s["artista"] = s.get("artista") or m.get("artista")
            if not s.get("ouvir") and ouvir:
                s.update(ouvir=ouvir, audio=True)
        else:
            linhas_soltas[k] = _solta(m, data, ouvir, loc)
            itens.append(linhas_soltas[k])

    st, com, votos = {b["id"]: b["st"] for b in pc}, {b["id"] for b in pc if b["stems"]}, guarda.ler(stems.VOTOS, {})
    for it in itens:
        it["stems_st"] = _stems_st(it, st, com, votos)
    itens.sort(key=lambda i: i.get("data") or "", reverse=True)
    return {"beats": itens, "fontes": fontes}
