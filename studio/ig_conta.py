# Conectar o Instagram pela aba Pitch (T196), com permissão para ler as mensagens. O navegador do sistema abre a
# mesma autorização do site da 1CE; no fim ela volta para http://127.0.0.1:<porta>/instagram só com o resultado.
# A chave do Instagram fica no servidor da 1CE: aqui não passa código nem token. O navegador precisa estar na
# mesma conta 1CE do app. Contrato em 1ce-v2 docs/instagram-integration.md (T196) e em docs/pitch.md.
import re, secrets, threading, time
from html import escape
from urllib.parse import urlsplit

import pitch
import servicos as sv
import sessao

ROTA = "/api/desktop/instagram/connect"
REASON_RE = re.compile(r"[a-z_]{1,64}")
_lock = threading.Lock()
FLUXO = {"state": None, "ate": 0, "fim": None}  # a janela aberta agora, ou o resultado que a tela ainda não leu
ULTIMO = {"r": None}  # o resultado que a página do navegador mostra

EXPIROU = "The Instagram window expired. Connect again."
DE_NOVO = "Instagram did not finish connecting. Try again."
MSG = {
    "instagram_session_missing": "Your browser is not signed in to 1CE. Sign in at 1ce.lol there, then connect again.",
    "instagram_other_account": "Your browser is signed in to another 1CE account. Switch to the account you use in this app, then connect again.",
    "instagram_professional_account_required": "This Instagram is a personal account. Change it to Creator or Business in the Instagram app, then connect again.",
    "instagram_state_expired": EXPIROU,
    "instagram_data_deletion_pending": sv.CODIGOS["instagram_data_deletion_pending"][0],
}


def _pendente():
    return {"st": "pending", "ate": int(FLUXO["ate"])}


def conectar(porta):
    """Abre a autorização no navegador. Começar outra vez invalida a janela anterior."""
    if not sessao.ativa():  # a 1CE recusa chaves de API nesta rota
        raise sv.ErroServico("Sign in to 1CE in Settings to connect your Instagram.", 409, "sign_in_required")
    state = sessao._b64(secrets.token_bytes(32))
    with _lock:
        FLUXO.update(state=state, ate=time.time() + 600, fim=None)
    try:
        r = sv.onece(ROTA, body={"port": int(porta), "state": state}, method="POST", timeout=30)
        url = r.get("authorizeUrl") if isinstance(r, dict) else None
        if not isinstance(url, str) or not sessao.url_ok(url) or urlsplit(url).path != "/auth/instagram/start":
            raise sv.ErroServico("1CE sent an invalid Instagram link.", 502)
    except sv.ErroServico as e:
        _soltar(state)
        if e.http == 401 or not sessao.ativa():
            raise sv.ErroServico(sv.EXPIROU, 409, "sign_in_required")
        if e.codigo == "instagram_rate_limited":  # aqui o limite é da 1CE: 10 janelas em 10 minutos
            raise sv.ErroServico("Too many tries. Wait 10 minutes and connect again.", 429, e.codigo)
        raise
    except Exception:
        _soltar(state)
        raise
    with _lock:
        if FLUXO["state"] != state:  # cancelado ou recomeçado enquanto a 1CE respondia: não abre esta janela
            return _pendente() if FLUXO["state"] else {"st": None}
        r = _pendente()
    pitch._abrir_no_navegador(url)
    return r


def _soltar(state):
    with _lock:
        if FLUXO["state"] == state:
            FLUXO.update(state=None, ate=0)


def reabrir(porta):
    """O link da 1CE abre uma vez só, então abrir de novo pede outro."""
    with _lock:
        vale = FLUXO["state"] and time.time() < FLUXO["ate"]
    if not vale:
        raise ValueError(EXPIROU)
    return conectar(porta)


def cancelar():
    with _lock:
        FLUXO.update(state=None, ate=0, fim=None)
    return {"st": None}


def fluxo():
    """pending, ou o resultado (entregue uma vez só): connected, cancelled, expired ou error."""
    with _lock:
        if FLUXO["fim"]:
            r, FLUXO["fim"] = FLUXO["fim"], None
            return r
        if not FLUXO["state"]:
            return {"st": None}
        if time.time() < FLUXO["ate"]:
            return _pendente()
        FLUXO.update(state=None, ate=0)
        return {"st": "expired", "msg": EXPIROU}


def callback(q):
    """GET /instagram?state&status. Devolve o resultado, ou None se esta janela não vale mais (o state vale uma vez)."""
    state, status = str(q.get("state") or ""), q.get("status")
    if status == "connected":
        r = {"st": "connected", "mensagens": q.get("messages") == "1"}
    elif status == "cancelled":
        r = {"st": "cancelled", "msg": "You cancelled in Instagram. Nothing was changed."}
    else:
        cod = str(q.get("reason") or "")
        cod = cod if REASON_RE.fullmatch(cod) else "instagram_authorization_failed"
        r = {"st": "error", "codigo": cod, "msg": MSG.get(cod, DE_NOVO)}
    with _lock:
        if not sessao.B64_43.match(state) or not FLUXO["state"] or not secrets.compare_digest(state, FLUXO["state"]):
            return None
        FLUXO.update(state=None, ate=0, fim=r)
        ULTIMO["r"] = r
    return r


def pagina(velha=False):
    """O que o navegador mostra no fim. Fecha sozinha quando não há nada para ler."""
    r = None if velha else ULTIMO["r"]
    if not r:
        return sessao.pagina_html("This window is not active", "Go back to 1CE Desktop and check Pitch there.", False)
    if r["st"] == "connected":
        if r["mensagens"]:
            return sessao.pagina_html("Instagram connected", "Go back to 1CE Desktop. You can close this tab.", True, True)
        return sessao.pagina_html("Instagram connected", "Messages were not allowed, so Pitch cannot show your conversations. "
                                  "To see them, connect again in 1CE Desktop and keep messages allowed.", True)
    if r["st"] == "cancelled":
        return sessao.pagina_html("Instagram not connected", "Nothing was changed. You can close this tab.", False, True)
    if r["codigo"] == "instagram_session_missing":
        corpo = (f'This browser is not signed in to 1CE. <a style="color:#a78bfa" href="{escape(sessao.WEB)}/login">Sign in at 1ce.lol</a>, '
                 "then go back to 1CE Desktop and connect again.")
    else:
        corpo = escape(r["msg"])
    return sessao.pagina_html("Instagram not connected", corpo, False)
