# Enviar beats e packs por e-mail pela aba Pitch (T205), do Gmail do próprio usuário. Aqui só passam o pedido e a
# resposta: quem monta o e-mail, confere os MP3s, fala com o Gmail e evita o envio repetido é a API da 1CE. A
# permissão do Google (só enviar) fica no servidor da 1CE; aqui não passa código nem token, e nada é gravado neste PC.
# Nada sai sem a revisão: a 1CE só aceita o envio com o "revision" que ela mesma devolveu. Contrato em docs/pitch.md.
import re, threading, time
from urllib.parse import urlsplit

import pitch
import servicos as sv
import sessao

BASE = "/api/desktop"
FLUXO_RE = re.compile(r"[A-Za-z0-9_-]{20,200}")
_lock = threading.Lock()
# a janela do Google aberta agora; "vez" muda a cada janela, para a resposta de uma antiga não mexer na nova
FLUXO = {"vez": None, "id": None, "outra": False, "ate": 0}

EXPIROU = "The Gmail window expired. Connect again."
DE_NOVO = "Gmail did not finish connecting. Try again."
MSG_FLUXO = {
    "gmail_denied": "Google did not allow this connection. Try again.",
    "gmail_scope_missing": "Google did not give permission to send e-mail. Connect again and allow it.",
    "gmail_unavailable": "Gmail is not responding. Try again.",
    "gmail_session_missing": "Your browser is not signed in to 1CE. Sign in at 1ce.lol there, then connect again.",
    "gmail_other_account": "Your browser is signed in to another 1CE account. Switch to the account you use in this app, then connect again.",
}


def _api(path, body=None, method=None, timeout=60):
    if not sessao.ativa():  # a 1CE recusa chaves de API nestas rotas
        raise sv.ErroServico("Sign in to 1CE in Settings to send e-mails from Pitch.", 409, "sign_in_required")
    try:
        r = sv.onece(BASE + path, body=body, method=method, timeout=timeout)
    except sv.ErroServico as e:
        if e.http == 401 or not sessao.ativa():
            raise sv.ErroServico(sv.EXPIROU, 409, "sign_in_required") from None
        raise
    if not isinstance(r, dict):
        raise sv.ErroServico("1CE returned an unexpected answer.", 502)
    return r


# ---------- a conta que envia ----------
def _fora(motivo):
    return {"available": False, "reason": motivo, "connected": False, "account": None, "suggested": None,
            "limits": None, "remainingToday": 0}


def estado():
    """De qual Gmail sai e quanto ainda dá para enviar hoje."""
    try:
        return _api("/gmail/status", timeout=20)
    except sv.ErroServico as e:
        if e.codigo == "sign_in_required":
            return _fora("sign_in")
        if e.codigo == "desktop_route_forbidden" or e.code == 404:  # uma 1CE que ainda não tem estas rotas
            return _fora("not_ready")
        raise


def desconectar():
    """A 1CE devolve a permissão ao Google e esquece a conta. Os e-mails já enviados continuam no Gmail."""
    _api("/gmail/connection", method="DELETE")
    return estado()


# ---------- conectar (janela do Google no navegador) ----------
def _pendente():
    return {"st": "pending", "ate": int(FLUXO["ate"])}


def _soltar(vez):
    """Fecha esta janela, se ela ainda for a atual."""
    with _lock:
        if FLUXO["vez"] is not vez:
            return False
        FLUXO.update(vez=None, id=None, ate=0)
        return True


def _agora():
    with _lock:
        return _pendente() if FLUXO["vez"] else {"st": None}


def _abrir(outra):
    vez = object()
    with _lock:
        FLUXO.update(vez=vez, id=None, outra=outra, ate=time.time() + 600)
    try:
        r = _api("/gmail/connect", {"other": outra}, timeout=30)
        fid, url = r.get("flowId"), r.get("authorizeUrl")
        if (not isinstance(fid, str) or not FLUXO_RE.fullmatch(fid) or not isinstance(url, str)
                or not sessao.url_ok(url) or urlsplit(url).path != "/auth/gmail/start"):
            raise sv.ErroServico("1CE sent an invalid Gmail link.", 502)
        dura = r.get("expiresIn")
        dura = min(max(dura, 60), 600) if type(dura) is int else 600
    except Exception:
        _soltar(vez)
        raise
    with _lock:
        if FLUXO["vez"] is not vez:  # cancelado ou recomeçado enquanto a 1CE respondia: não abre esta janela
            return _pendente() if FLUXO["vez"] else {"st": None}
        FLUXO.update(id=fid, ate=time.time() + dura)
        r = _pendente()
    pitch._abrir_no_navegador(url)
    return r


def conectar(body):
    """Abre o Google na conta que a 1CE sugere ou, com "outra", na que a pessoa escolher lá."""
    return _abrir(body.get("outra") is True)


def reabrir():
    """O link da 1CE abre uma vez só, então abrir de novo pede outro."""
    with _lock:
        vale, outra = FLUXO["vez"] and time.time() < FLUXO["ate"], FLUXO["outra"]
    if not vale:
        raise ValueError(EXPIROU)
    return _abrir(outra)


def cancelar():
    with _lock:
        FLUXO.update(vez=None, id=None, ate=0)
    return {"st": None}


def fluxo():
    """pending, ou o resultado (entregue uma vez só): connected, cancelled, expired ou error."""
    with _lock:
        vez, fid, ate = FLUXO["vez"], FLUXO["id"], FLUXO["ate"]
    if not vez:
        return {"st": None}
    if time.time() >= ate:
        return {"st": "expired", "msg": EXPIROU} if _soltar(vez) else _agora()
    if not fid:  # a 1CE ainda está criando o link
        return _agora()
    try:
        r = _api("/gmail/flows/" + fid, timeout=20)
        st, erro = r.get("status"), r.get("error")
    except sv.ErroServico as e:
        if e.codigo != "gmail_flow_not_found":
            raise
        st, erro = "expired", None
    if st == "pending" or not _soltar(vez):
        return _agora()
    if st == "connected":
        return {"st": "connected"}
    if st == "cancelled":
        return {"st": "cancelled", "msg": "You cancelled in Google. Nothing was changed."}
    if st == "expired":
        return {"st": "expired", "msg": EXPIROU}
    return {"st": "error", "msg": MSG_FLUXO.get(erro, DE_NOVO) if isinstance(erro, str) else DE_NOVO}


# ---------- revisar, enviar e acompanhar ----------
def _id(v):
    v = v.lower() if isinstance(v, str) else ""
    if not pitch.UUID_RE.fullmatch(v):
        raise sv.ErroServico("This e-mail was not found.", 404, "email_not_found")
    return v


def revisar(body):
    """O que sairia, para quem e de quem. Não envia nada."""
    return _api("/emails/review", {"items": body.get("items"), "to": body.get("to") or []})


def enviar(body):
    """Envia o que foi revisado. O mesmo "id" nunca envia duas vezes: devolve como está aquele envio."""
    return _api("/emails", {**{k: body.get(k) for k in ("id", "items", "to", "subject", "message", "revision")},
                            "repeat": body.get("repeat") is True})


def envio(ident):
    return _api("/emails/" + _id(ident), timeout=20)


def envios():
    return _api("/emails", timeout=20)


def repetir(body):
    """Só os endereços que falharam; um que talvez tenha saído precisa do "confirm" da pessoa."""
    return _api("/emails/" + _id(body.get("id")) + "/retry",
                {"emails": body.get("emails"), "confirm": body.get("confirm") is True})
