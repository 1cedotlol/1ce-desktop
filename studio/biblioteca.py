# Biblioteca local: pastas de beats escolhidas pelo usuário, leitura das pastas e regras de nome.
# Tudo aqui só lê o disco; renomear fica em nomes.py.
import hashlib, json, os, re, threading, time
from collections import Counter
from functools import lru_cache

HERE = os.path.dirname(os.path.abspath(__file__))
DADOS = os.environ.get("STUDIO_DADOS") or os.path.join(HERE, "dados")  # outra pasta só para testes
CONFIG = os.path.join(DADOS, "config.json")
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

_io = threading.Lock()


def ler_json(path, padrao):
    try:
        with open(path, encoding="utf-8-sig") as f:
            return json.load(f)
    except (OSError, ValueError):
        return padrao


def gravar_json(path, obj):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with _io:
        tmp = f"{path}.{threading.get_ident()}.tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(obj, f, ensure_ascii=False, indent=1)
        os.replace(tmp, path)


# ---------- ajustes ----------
def config():
    c = ler_json(CONFIG, None)
    if c is None:
        c = {"pastas": [], "tags": []}
        gravar_json(CONFIG, c)
    c.setdefault("pastas", [])
    c.setdefault("tags", [])
    return c


_TAGS = {"v": None}


def salvar_config(c):
    gravar_json(CONFIG, c)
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


def scan():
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
                renders = sorted([f for f in files if f.lower().endswith(AUDIO)],
                                 key=lambda f: os.path.getmtime(os.path.join(d, f)), reverse=True)
                flp = max(flps, key=lambda f: os.path.getmtime(os.path.join(d, f)))
                mtime = os.path.getmtime(os.path.join(d, flp))
            except OSError:
                continue
            bpm, key = parse_name(folder)
            collab = re.findall(r"@[\w.]+", folder)
            bid = bid_de(d)
            nuvem = next((r for r in drive if _dentro_de(d, r)), None)
            fora = None
            if not renders:
                if mp3s is None:
                    mp3s = _mp3s()
                fora = mp3s.get(_chave(folder)) or mp3s.get(_chave(flp))
            out[bid] = {
                "id": bid, "nome": folder, "pasta": d,
                "lugar": (os.path.basename(nuvem.rstrip("\\/")) or "Google Drive") if nuvem else lugar(d),
                "origem": "Google Drive" if nuvem else "PC" if origem.upper() == "C:" else f"Drive {origem.upper()}",
                "nuvem": "drive" if nuvem else None,
                "bpm": bpm, "tom": key, "collab": collab,
                "data": time.strftime("%Y-%m-%d", time.localtime(mtime)),
                "audio": os.path.join(d, renders[0]) if renders else fora,
                "audios": len(renders) or int(bool(fora)), "renders": renders[:12] or ([os.path.basename(fora)] if fora else []),
                "flp": os.path.join(d, flp), "flps": len(flps),
                "stems": _stems_em(d, files, todos),
            }
    return out


CACHE = {"beats": {}, "t": 0}
LOCK = threading.Lock()


def beats(force=False):
    with LOCK:
        if force or not CACHE["beats"]:
            CACHE["beats"] = scan()
            CACHE["t"] = time.time()
            _TAGS["v"] = None
        return CACHE["beats"]


def publico(b):
    """O que vai para o navegador (sem caminhos de stems)."""
    x = {k: b.get(k) for k in ("id", "nome", "pasta", "lugar", "origem", "nuvem", "bpm", "tom", "collab", "data", "audio", "audios")}
    x["collab"] = [c for c in b["collab"] if c.lower() not in {t.lower() for t in tags()}]
    x["stems"] = bool(b.get("stems"))
    return x
