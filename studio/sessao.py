# "Entrar com 1CE": o mesmo login da 1CE web, feito no navegador do sistema (PKCE, igual ao envio do Desktop).
# A 1CE devolve ao Studio (http://127.0.0.1:<porta>/callback) um código de uso único; o Studio troca esse código
# por um par de tokens só deste PC: acesso curto (15 min) e renovação que gira a cada uso.
# O par fica cifrado pelo Windows junto das chaves (contas.py, serviço "onece", info.modo = "sessao") e nunca
# vai para o navegador, para log ou para URL. A chave de API colada à mão continua valendo como alternativa.
import base64, hashlib, json, os, re, secrets, threading, time
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode, urlsplit
from urllib.request import Request, urlopen

import contas
import servicos as sv

WEB = os.environ.get("ONECE_WEB", "https://1ce.lol").rstrip("/")
DISPOSITIVO = "1CE Desktop (Windows)"
VALIDADE = 600  # segundos para terminar o login no navegador
FOLGA = 60  # renova o acesso quando falta menos que isto
B64_43 = re.compile(r"^[A-Za-z0-9_-]{43}$")
TOK_A = re.compile(r"^dsk_a_[A-Za-z0-9_-]{20,200}$")
TOK_R = re.compile(r"^dsk_r_[A-Za-z0-9_-]{20,200}$")
CODIGO = re.compile(r"^[A-Za-z0-9_-]{20,200}$")

_pend = {}  # state -> (verifier, expira)
_pend_lock = threading.Lock()
_lock = threading.Lock()  # uma renovação por vez: o token de renovação só vale uma vez
# só estas respostas dizem que a sessão acabou; um 403 de proxy, antivírus ou rede de hotel não encerra o login
FIM = {"desktop_session_expired", "desktop_session_revoked", "invalid_desktop_exchange"}
ULTIMO = {"st": None, "msg": None, "quando": 0}  # o último login, para a tela acompanhar
CANCELADO = "Sign-in was cancelled."

MSG_TROCA = {
    "invalid_desktop_exchange": "1CE could not confirm this sign-in. Start again in the app.",
    "desktop_code_expired": "The sign-in took too long. Start again in the app.",
    "desktop_unavailable": "This 1CE account cannot use the desktop app yet.",
}


def _b64(b):
    return base64.urlsafe_b64encode(b).rstrip(b"=").decode()


def _post(path, body=None, bearer=None, timeout=30):
    """POST nas rotas /auth/desktop/* (sem cookie e sem Origin). Devolve (status, json); status 0 = sem conexão."""
    req = Request(sv.ONECE + path, data=json.dumps(body if body is not None else {}).encode(), method="POST",
                  headers={"User-Agent": "1ce-studio", "Content-Type": "application/json", "Accept": "application/json"})
    if bearer:
        req.add_unredirected_header("Authorization", "Bearer " + bearer)
    try:
        with urlopen(req, timeout=timeout) as r:
            j = json.loads(r.read() or b"{}")
            return r.status, j if isinstance(j, dict) else {}
    except HTTPError as e:
        try:
            j = json.loads(e.read()[:4000] or b"{}")
        except ValueError:
            j = {}
        return e.code, j if isinstance(j, dict) else {}
    except (URLError, TimeoutError, ConnectionError, ValueError):
        return 0, {}


def ativa():
    return contas.info("onece").get("modo") == "sessao"


def _ler():
    if not ativa():
        return None
    try:
        d = json.loads(contas.ler("onece") or "")
    except ValueError:
        return None
    return d if isinstance(d, dict) and d.get("a") and d.get("r") else None


def _par(j):
    """Par de tokens de uma resposta de /token ou /refresh (ou None se veio fora do formato)."""
    a, r = j.get("accessToken"), j.get("refreshToken")
    if not (isinstance(a, str) and isinstance(r, str) and TOK_A.match(a) and TOK_R.match(r)):
        return None
    agora = time.time()
    try:
        ea = min(max(int(j.get("expiresIn") or 900), 30), 86400)
        er = max(int(j.get("refreshExpiresIn") or 0), 0)
    except (TypeError, ValueError):
        ea, er = 900, 0
    return {"a": a, "r": r, "ae": agora + ea, "re": agora + er if er else 0}


def _sem_sessao():
    return sv.ErroServico("Sign in with 1CE in Settings.", 409)


# ---------- login ----------
def iniciar(porta):
    """Abre a página de login da 1CE no navegador do sistema. O resultado chega em callback()."""
    verifier = _b64(secrets.token_bytes(48))  # 64 caracteres [A-Za-z0-9_-]
    challenge = _b64(hashlib.sha256(verifier.encode()).digest())
    state = _b64(secrets.token_bytes(32))
    agora = time.time()
    with _pend_lock:
        for k in [k for k, v in _pend.items() if v[1] < agora]:
            _pend.pop(k)
        while len(_pend) >= 5:
            _pend.pop(min(_pend, key=lambda k: _pend[k][1]))
        _pend[state] = (verifier, agora + VALIDADE)
    url = f"{WEB}/app/desktop-login?" + urlencode({"code_challenge": challenge, "state": state, "port": int(porta)})
    ULTIMO.update(st="esperando", msg=None, quando=int(agora))
    os.startfile(url)
    return publico()


def _falhou(msg):
    ULTIMO.update(st="erro", msg=msg, quando=int(time.time()))
    return False


def callback(q):
    """GET /callback?code&state (ou error). Confere o state (uso único), troca o código e guarda o par de tokens."""
    state = str(q.get("state") or "")
    with _pend_lock:
        item = _pend.pop(state, None) if B64_43.match(state) else None
    if not item or item[1] < time.time():
        return _falhou("This sign-in link expired or was already used. Start again in the app.")
    if q.get("error"):
        return _falhou(CANCELADO)
    code = str(q.get("code") or "")
    if not CODIGO.match(code):
        return _falhou("1CE sent an invalid sign-in code. Start again in the app.")
    st, j = _post("/auth/desktop/token", {"code": code, "codeVerifier": item[0], "deviceName": DISPOSITIVO})
    if st == 0:
        return _falhou("No connection to 1CE. Check the internet and start again.")
    if st != 200:
        return _falhou(MSG_TROCA.get(j.get("code"), f"1CE answered {st}. Start again in the app."))
    par = _par(j)
    if not par:
        return _falhou("1CE answered in an unexpected format. Start again in the app.")
    u = j.get("user") if isinstance(j.get("user"), dict) else {}
    # "usuario" e não "nome": contas.resumo() já usa "nome" para o nome do serviço
    info = {"modo": "sessao", "email": str(u.get("email") or "")[:200], "usuario": str(u.get("name") or "")[:120]}
    with _lock:
        velho = _ler()
        contas.salvar("onece", json.dumps(par), info)  # troca a chave colada ou um login anterior
    if velho and velho["r"] != par["r"]:
        _post("/auth/desktop/revoke", bearer=velho["r"], timeout=10)  # a sessão anterior deste PC deixa de valer
    sv.onece_esquecer()
    try:
        contas.atualizar_info("onece", sv.onece_testar(par["a"]))
    except sv.ErroServico:
        pass  # o login vale mesmo se a biblioteca não responder agora
    ULTIMO.update(st="ok", msg=info["email"], quando=int(time.time()))
    return True


def publico():
    return {"st": ULTIMO["st"], "msg": ULTIMO["msg"], "quando": ULTIMO["quando"]}


def cancelar():
    """O usuário desistiu do login: os links abertos no navegador deixam de valer."""
    with _pend_lock:
        _pend.clear()
    if ULTIMO["st"] == "esperando":
        ULTIMO.update(st=None, msg=None, quando=0)
    return publico()


# ---------- token de acesso ----------
def token(antigo=None):
    """Token de acesso válido. Renova (uma vez por vez) quando está perto de vencer ou quando a 1CE recusou `antigo`."""
    d = _ler()
    if not d:
        raise _sem_sessao()
    if antigo is None and d["ae"] - time.time() > FOLGA:
        return d["a"]
    with _lock:
        d = _ler()  # outra requisição pode ter renovado enquanto esta esperava
        if not d:
            raise _sem_sessao()
        if d["a"] != antigo and d["ae"] - time.time() > FOLGA:
            return d["a"]
        st, j = _post("/auth/desktop/refresh", {"refreshToken": d["r"]})
        if st == 200:
            par = _par(j)
            if par:
                contas.trocar("onece", json.dumps(par))  # grava o par novo antes de seguir
                return par["a"]
            raise sv.ErroServico("1CE answered in an unexpected format while renewing your sign-in.", 502)
        if j.get("code") in FIM:
            _derrubar(d)
            raise sv.ErroServico(sv.EXPIROU, 401, j.get("code"))
        if st == 0:
            raise sv.ErroServico("No connection to 1CE.", 503)
        if st == 429:
            raise sv.ErroServico("1CE asked for a pause (too many requests). Try again in a few minutes.", 429)
        raise sv.ErroServico(f"1CE answered {st} while renewing your sign-in.", 502)


def _derrubar(d):
    """A 1CE não aceita mais esta sessão: apaga o par deste PC (só se ainda for o mesmo par)."""
    if _ler() == d:
        contas.remover("onece")
        sv.onece_esquecer()
        # a tela (já em Ajustes) avisa em vez de só sumir
        ULTIMO.update(st="expirou", msg="Your 1CE sign-in expired or was ended on the web. Sign in again.", quando=int(time.time()))


def sair():
    """Sai da 1CE neste PC: avisa a 1CE (revoga a sessão, se der) e apaga o par guardado."""
    with _lock:
        d = _ler()
        if d:
            _post("/auth/desktop/revoke", bearer=d["r"], timeout=10)  # melhor esforço; sai mesmo sem internet
        contas.esquecer("onece")
    sv.onece_esquecer()
    ULTIMO.update(st=None, msg=None, quando=0)


def pagina(ok, msg):
    """Página que o navegador mostra depois do login (nada de token aqui). Fecha sozinha no sucesso e no cancelar;
    um erro fica aberto para ser lido. Se o navegador não deixar fechar, o texto pede para fechar a aba."""
    from html import escape
    return pagina_html("You're signed in" if ok else "Sign-in did not finish",
                       "Go back to 1CE Desktop. You can close this tab." if ok else escape(msg or "Start again in the app."),
                       ok, ok or msg == CANCELADO)


def pagina_html(titulo, corpo, ok, fechar=False):
    """Página de volta no navegador, com o visual do Studio. `titulo` e `corpo` são HTML pronto (já com escape)."""
    cor = "#a78bfa" if ok else "#f87171"
    fecha = "<script>setTimeout(function(){window.close()},1500)</script>" if fechar else ""
    return f"""<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="no-referrer"><title>1CE Desktop</title>
<body style="margin:0;min-height:100vh;display:grid;place-items:center;background:#0a0a0b;color:#f4f4f5;font:16px/1.5 system-ui,Segoe UI,sans-serif">
<main style="text-align:center;padding:32px;max-width:420px"><div style="font:800 13px/1 system-ui;letter-spacing:.2em;color:{cor}">1CE DESKTOP</div>
<h1 style="font:800 34px/1.1 'Arial Narrow',system-ui;text-transform:uppercase;margin:14px 0 10px">{titulo}</h1>
<p style="color:#a1a1aa;margin:0">{corpo}</p></main>{fecha}</body></html>"""


def url_ok(url):
    """Só abre no navegador links da própria API da 1CE (https, ou http em 127.0.0.1 nos testes)."""
    u, api = urlsplit(url), urlsplit(sv.ONECE)
    if u.scheme != api.scheme or u.netloc != api.netloc or u.username or u.password:
        return False
    return u.scheme == "https" or (u.scheme == "http" and u.hostname in ("127.0.0.1", "localhost"))
