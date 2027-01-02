# Google Drive pela conta 1CE, sem o app Google Drive para computador: o usuário marca os áudios na janela do
# próprio Google (no navegador do sistema) e a 1CE recebe permissão só para esses arquivos (escopo drive.file).
# O Studio lista, toca e baixa pela API da 1CE com o login do Desktop. A chave do Google fica só no servidor
# da 1CE; aqui não passa nenhum token do Google. As pastas pelo Google Drive para computador (gdrive.py)
# continuam como alternativa.
import os, re, threading, time
from urllib.parse import quote

import sessao
import servicos as sv

BASE = "/api/desktop/google-drive"
ID_RE = re.compile(r"^[A-Za-z0-9_-]{1,256}$")
FLUXO_RE = re.compile(r"^[A-Za-z0-9_-]{20,200}$")
AUDIO = (".wav", ".mp3", ".flac", ".m4a", ".aif", ".aiff", ".ogg", ".aac", ".opus")
# nome sem extensão de áudio (ex.: "beat final"): vale o tipo que o Google informa
MIME_EXT = {"audio/mpeg": ".mp3", "audio/mp3": ".mp3", "audio/wav": ".wav", "audio/x-wav": ".wav", "audio/wave": ".wav",
            "audio/vnd.wave": ".wav", "audio/flac": ".flac", "audio/x-flac": ".flac", "audio/mp4": ".m4a",
            "audio/x-m4a": ".m4a", "audio/aiff": ".aif", "audio/x-aiff": ".aif", "audio/ogg": ".ogg", "audio/aac": ".aac",
            "audio/opus": ".opus"}
SERVICO = "Google Drive"
_lock = threading.Lock()
_cache = {"st": None, "st_t": 0, "arq": None, "arq_t": 0, "g": 0}
FLUXO = {"id": None, "url": None, "ate": 0}  # janela do Google aberta agora (o id e o link não vão para a tela)

# resultado de uma janela do Google que não deu certo (status "error" no polling)
MSG_FLUXO = {
    "google_drive_denied": "You cancelled in Google. Nothing was added.",
    "google_drive_no_files": "No file was picked. Nothing was added.",
    "google_drive_invalid_pick": "Those files cannot be used. Pick audio files (WAV, MP3 and others) or ZIP.",
    "google_drive_file_limit": "You reached the limit of 500 Google Drive files. Forget some first.",
    "google_drive_scope_missing": "Google did not give access to the files. Try again and allow access.",
    "google_drive_unavailable": "Google Drive is not answering right now. Try again in a minute.",
    "google_drive_session_missing": "Your browser is not signed in to 1CE. Sign in at 1ce.lol there, then try again.",
    "google_drive_other_account": "Your browser is signed in to another 1CE account. Switch to the account you use in this app, then try again.",
}


def esquecer_cache():
    """Sem esperar uma leitura em andamento: o que ela trouxer depois disto não fica guardado."""
    with _lock:
        _cache.update(st=None, st_t=0, arq=None, arq_t=0, g=_cache["g"] + 1)


def _api(path, body=None, method=None, timeout=60):
    return sv.onece(BASE + path, body=body, method=method, timeout=timeout, servico=SERVICO)


def _arquivo(f):
    if not isinstance(f, dict) or not ID_RE.match(str(f.get("id") or "")):
        return None
    nome = str(f.get("name") or "").strip() or "(no name)"
    try:
        tam = int(f.get("size") or 0)
    except (TypeError, ValueError):
        tam = 0
    tipo = str(f.get("mimeType") or "")
    ext = os.path.splitext(nome)[1].lower()
    if ext not in AUDIO:
        ext = MIME_EXT.get(tipo.split(";")[0].strip().lower(), "")
    return {"id": str(f["id"]), "nome": nome, "tipo": tipo, "tamanho": tam,
            "mod": str(f.get("modifiedAt") or ""), "add": str(f.get("addedAt") or ""),
            "ext": ext, "audio": bool(ext)}


def status(fresco=False):
    """{conectado, conta, arquivos, quando}. Sem login 1CE: não conectado (não chama a rede)."""
    if not sessao.ativa():
        return {"conectado": False, "conta": None, "arquivos": 0, "quando": None}
    with _lock:
        if not fresco and _cache["st"] and time.time() - _cache["st_t"] < 30:
            return _cache["st"]
        g = _cache["g"]
    r = _api("/status", timeout=20)
    acc = r.get("account") if isinstance(r.get("account"), dict) else None
    st = {"conectado": bool(r.get("connected")), "conta": str(acc.get("email") or "")[:200] if acc else None,
          "arquivos": int(r.get("filesCount") or 0), "quando": r.get("updatedAt")}
    with _lock:
        if g == _cache["g"]:
            _cache.update(st=st, st_t=time.time())
    return st


def resumo():
    """Para /api/contas: nunca falha (sem rede, mostra o erro)."""
    if not sessao.ativa():
        return {"conectado": False, "login": False}
    try:
        return {**status(), "login": True}
    except sv.ErroServico as e:
        return {"conectado": False, "login": sessao.ativa(), "erro": str(e)}


def arquivos(fresco=False):
    if not sessao.ativa():
        return []
    with _lock:
        if not fresco and _cache["arq"] is not None and time.time() - _cache["arq_t"] < 60:
            return _cache["arq"]
        g = _cache["g"]
    lista = [a for a in (_arquivo(f) for f in _api("/files").get("files") or []) if a]
    with _lock:
        if g == _cache["g"]:
            _cache.update(arq=lista, arq_t=time.time())
    return lista


# ---------- escolher arquivos (janela do Google no navegador) ----------
def escolher():
    if not sessao.ativa():
        raise sv.ErroServico("Sign in with 1CE first: Google Drive files come through your 1CE account.", 409)
    r = _api("/pick", {})
    fid, url = str(r.get("flowId") or ""), str(r.get("authorizeUrl") or "")
    if not FLUXO_RE.match(fid) or not sessao.url_ok(url) or not url.split("?")[0].endswith("/auth/google-drive/start"):
        raise sv.ErroServico("1CE sent an invalid Google Drive link.", 502)
    try:
        dura = min(max(int(r.get("expiresIn") or 600), 60), 600)
    except (TypeError, ValueError):
        dura = 600
    FLUXO.update(id=fid, url=url, ate=time.time() + dura)
    os.startfile(url)
    return {"st": "pending", "ate": int(FLUXO["ate"])}


def reabrir():
    if not FLUXO["id"] or time.time() > FLUXO["ate"]:
        raise ValueError("The Google Drive window expired. Start again.")
    os.startfile(FLUXO["url"])
    return {"st": "pending", "ate": int(FLUXO["ate"])}


def cancelar():
    FLUXO.update(id=None, url=None, ate=0)
    return {"st": None}


def fluxo():
    """Como está a janela do Google: pending, connected (com quantos arquivos), cancelled, error ou expired."""
    fid = FLUXO["id"]
    if not fid:
        return {"st": None}
    if time.time() > FLUXO["ate"]:
        cancelar()
        return {"st": "expired", "msg": "The Google Drive window expired. Start again."}
    try:
        r = _api("/flows/" + fid, timeout=20)
    except sv.ErroServico as e:
        if e.codigo == "google_drive_flow_not_found":
            cancelar()
            return {"st": "expired", "msg": str(e)}
        raise
    st = r.get("status")
    if st == "pending":
        return {"st": "pending", "ate": int(FLUXO["ate"])}
    cancelar()
    esquecer_cache()
    if st == "connected":
        return {"st": "connected", "n": len(r.get("files") or [])}
    if st == "cancelled":
        return {"st": "cancelled", "msg": "You cancelled in Google. Nothing was added."}
    return {"st": "error", "msg": MSG_FLUXO.get(r.get("error"), "Google Drive could not add the files. Try again.")}


# ---------- esquecer, desconectar, tocar e baixar ----------
def _id(fid):
    fid = str(fid or "")
    if not ID_RE.match(fid):
        raise ValueError("Invalid Google Drive file.")
    return fid


def esquecer(fid):
    """Tira um arquivo da lista da 1CE. O arquivo continua no Google Drive."""
    _api("/files/" + quote(_id(fid), safe=""), method="DELETE")
    esquecer_cache()


def desconectar():
    """A 1CE devolve a permissão do Google e esquece a lista. Nada muda no Drive."""
    if not sessao.ativa():
        return
    try:
        _api("/connection", method="DELETE")
    finally:
        esquecer_cache()


def abrir(fid, rng=None):
    return sv.onece_stream(f"{BASE}/files/{quote(_id(fid), safe='')}/content", rng, SERVICO)


def baixar(fid, limite):
    with abrir(fid) as r:
        n = int(r.headers.get("Content-Length") or 0)
        if n > limite:
            raise sv.ErroServico(f"File too large ({n // sv.MB} MB; limit {limite // sv.MB} MB).", 413)
        data = r.read(limite + 1)
    if len(data) > limite:
        raise sv.ErroServico(f"File too large (limit {limite // sv.MB} MB).", 413)
    return data
