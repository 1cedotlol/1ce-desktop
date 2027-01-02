# Conversa com o Samply, o Traktrain e a 1CE usando a chave que o próprio usuário conectou em Ajustes.
import hashlib, json, os, re, threading, time
from email.utils import parsedate_to_datetime
from http.client import HTTPException
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener, urlopen

import contas
from biblioteca import AUDIO_TODOS, sem_ext

SAMPLY = "https://samply.app/api/v0"
ONECE = os.environ.get("ONECE_API", "https://1ce-v2-production.up.railway.app")
MB = 1024 * 1024
LIMITE_AUDIO = 150 * MB
LIMITE_STEMS = 250 * MB


class ErroServico(Exception):
    def __init__(self, msg, code=502, codigo=None, http=None, dados=None):
        super().__init__(msg)
        self.code = code
        self.codigo = codigo  # o "code" que a API da 1CE manda no JSON de erro, quando manda
        self.http = http  # o status HTTP de verdade (code pode juntar 401 e 403)
        self.dados = dados or {}  # o JSON do erro (ex.: trackType e id no track_type_mismatch)


EXPIROU = "Your 1CE sign-in expired. Sign in again in Settings."
# códigos de erro da API da 1CE para o login do Desktop e o Google Drive (contrato T165)
CODIGOS = {
    "desktop_session_expired": (EXPIROU, 401),
    "desktop_session_revoked": (EXPIROU, 401),
    "desktop_route_forbidden": ("1CE does not let the desktop app do this yet.", 403),
    "google_drive_not_configured": ("Google Drive through 1CE is not ready yet. For now, use the Google Drive for desktop folders.", 503),
    "google_drive_connect_required": ("Google Drive is no longer connected. Choose your files in Google Drive again.", 409),
    "google_drive_file_not_found": ("This file is no longer in your Google Drive list.", 404),
    "google_drive_file_unavailable": ("Google Drive no longer opens this file. It may have been deleted or unshared.", 404),
    "google_drive_temporarily_unavailable": ("Google Drive is not answering right now. Try again in a minute.", 503),
    "google_drive_disconnect_retry": ("Google did not confirm the disconnection. Try again in a minute.", 503),
    "google_drive_flow_not_found": ("The Google Drive window expired. Start again.", 404),
    # som com voz (contrato T167)
    "invalid_track_type": ("1CE did not accept the type of this file (beat or song with vocals).", 400),
    "invalid_song_fields": ("1CE did not accept the song details (base beat or artist name).", 400),
    "base_beat_unavailable": ("The base beat is not in your 1CE library anymore (or is in the Trash). Choose another beat.", 400),
    "base_is_song": ("A song with vocals cannot be the base of another song. Choose the beat.", 409),
    "beat_has_songs": ("This beat already has songs with vocals linked to it, so it cannot become a song.", 409),
    "track_type_mismatch": ("On 1CE this file has a different type (beat or song with vocals).", 409),
    # conversas do Instagram na aba Pitch (contrato T191; esta rota manda o código em "error")
    "instagram_messages_unavailable": ("Instagram conversations are not available for your 1CE account yet.", 403),
    "instagram_not_connected": ("Connect your Instagram in Pitch first.", 409),
    "instagram_reconnect_required": ("Your Instagram connection expired. Connect it again in Pitch.", 409),
    "instagram_messages_permission_required": ("Allow messages for your Instagram in Pitch.", 409),
    "instagram_not_configured": ("Instagram is not available on 1CE right now. Try again later.", 503),
    "instagram_data_deletion_pending": ("1CE is still deleting the data of your old Instagram connection. Try again in a few minutes.", 409),
    "instagram_rate_limited": ("Instagram asked for a pause. Try again in a minute.", 429),
    "instagram_conversation_not_found": ("Instagram no longer shows this conversation.", 404),
    "instagram_unavailable": ("Instagram is not answering right now. Try again in a minute.", 503),
    "song_publish_unavailable": ("This item is published or in a sale, so it cannot become a song with vocals.", 409),
}
# e-mail do Pitch (T205): o texto da 1CE já vem pronto para a tela e diz qual endereço, beat ou limite
TEXTO_DA_1CE = re.compile(r"(?:email|gmail)_[a-z_]{1,60}|review_changed|already_sent")
TIPO_1CE = {"song": "a song with vocals", "beat": "a beat"}


def _erro_http(e, servico):
    """Erro HTTP de um serviço em ErroServico, com o código da 1CE quando vier."""
    try:
        corpo = e.read()[:4000]
    except Exception:
        corpo = b""
    try:
        j = json.loads(corpo or b"{}")
        codigo = j.get("code") if isinstance(j, dict) and isinstance(j.get("code"), str) else None
    except ValueError:
        j, codigo = {}, None
    j = j if isinstance(j, dict) else {}
    if codigo is None and isinstance(j.get("error"), str) and j["error"] in CODIGOS:
        codigo = j["error"]
    if codigo == "track_type_mismatch" and j.get("trackType") in TIPO_1CE:
        return ErroServico(f"On 1CE this file is already {TIPO_1CE[j['trackType']]}. Nothing was changed.",
                           409, codigo, e.code, j)
    if codigo in CODIGOS:
        msg, code = CODIGOS[codigo]
        return ErroServico(msg, code, codigo, e.code, j)
    if codigo and TEXTO_DA_1CE.fullmatch(codigo) and isinstance(j.get("error"), str):
        return ErroServico(j["error"][:300], e.code, codigo, e.code, j)
    if e.code in (401, 403):
        return ErroServico(f"{servico} rejected the key. Check it in Settings.", 401, codigo, e.code)
    if e.code == 404:
        return ErroServico(f"{servico} could not find this item.", 404, codigo)
    if e.code == 429:
        return ErroServico(f"{servico} asked for a pause (too many requests). Try again in a few minutes.", 429, codigo)
    if e.code == 409 and isinstance(j.get("error"), str):
        return ErroServico(f"{servico}: {j['error'][:200]}", 409, codigo, 409, j)
    return ErroServico(f"{servico} answered {e.code}: {corpo[:160].decode(errors='replace')}", 502, codigo, e.code, j)


def _req(url, token=None, body=None, method=None, data=None, headers=None, raw=False, timeout=60, servico="service"):
    h = {"User-Agent": "1ce-studio", **(headers or {})}
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    req = Request(url, data=data, headers=h, method=method)
    if token:
        req.add_unredirected_header("Authorization", "Bearer " + token)  # a chave nunca segue um redirecionamento
    try:
        with urlopen(req, timeout=timeout) as r:
            out = r.read()
    except HTTPError as e:
        raise _erro_http(e, servico)
    except (URLError, TimeoutError, ConnectionError) as e:
        raise ErroServico(f"No connection to {servico}.", 503)
    return out if raw else json.loads(out or b"{}")


def chave(servico):
    if servico == "onece":
        import sessao  # aqui dentro: sessao.py também importa este módulo
        if sessao.ativa():
            return sessao.token()
    k = contas.ler(servico)
    if not k:
        raise ErroServico(f"Connect your {contas.SERVICOS[servico]} account in Settings.", 409)
    return k


def _com_sessao(fn):
    """Chama a 1CE com a chave ou com o login do Desktop. No login, um 401 renova o acesso uma vez e tenta de novo
    (um 401 quer dizer que a 1CE não fez nada, então repetir é seguro)."""
    import sessao
    t = chave("onece")
    try:
        return fn(t)
    except ErroServico as e:
        if not sessao.ativa():
            raise
        if e.http == 403 and e.codigo not in CODIGOS:
            # 403 é "não pode", não "expirou": renovar o acesso não muda nada, e o texto de chave não serve para o login
            raise ErroServico("1CE did not allow this for your account.", 403, e.codigo, 403) from None
        if e.http != 401:
            raise
    return fn(sessao.token(antigo=t))


# ---------- Samply ----------
def samply(path, body=None, token=None):
    return _req(SAMPLY + path, token or chave("samply"), body=body, servico="Samply")


def samply_testar(token):
    ps = _req(SAMPLY + "/projects", token, servico="Samply")
    return {"projetos": len([p for p in ps if not p.get("archived")])}


def samply_projetos():
    return [{"id": p["id"], "nome": p["name"].strip() or "(no name)", "tamanho": p.get("size") or 0,
             "capa": p.get("artwork"), "mod": p.get("timeModified") or 0}
            for p in samply("/projects") if not p.get("archived")]


_cat = {}
_cat_lock = threading.Lock()


def samply_faixas(pid, nome_projeto="", fresco=False):
    """Faixas de áudio de um projeto. Pilhas de versões viram uma faixa só (a versão mais nova)."""
    with _cat_lock:
        hit = _cat.get(pid)
        if hit and not fresco and time.time() - hit[0] < 90:
            return hit[1]
    nodes = samply(f"/projects/{pid}/all")
    por_id = {n["id"]: n for n in nodes}
    pai = {c["id"]: n["id"] for n in nodes for c in n.get("children") or []}
    grupos = {}
    for n in nodes:
        if n.get("object") != "file" or n.get("trashed") or n.get("duration") is None:
            continue
        p = pai.get(n["id"])
        pilha = p if p and por_id.get(p, {}).get("object") == "stack" else None
        if pilha and por_id[pilha].get("trashed"):
            continue
        caminho, q, vistos = [], (pai.get(pilha) if pilha else p), set()
        while q in por_id and q not in vistos:
            vistos.add(q)
            if por_id[q].get("object") == "folder":
                if por_id[q].get("trashed"):
                    caminho = None
                    break
                caminho.append(por_id[q]["name"])
            q = pai.get(q)
        if caminho is None:
            continue
        grupos.setdefault(pilha or n["id"], []).append((n, " / ".join(reversed(caminho))))
    out = []
    for chave_, itens in grupos.items():
        itens.sort(key=lambda x: x[0].get("timeCreated") or 0, reverse=True)
        n, caminho = itens[0]
        out.append({"pid": pid, "fid": n["id"], "projeto": nome_projeto, "nome": n["name"], "titulo": sem_ext(n["name"]),
                    "caminho": caminho, "duracao": n.get("duration"), "criado": n.get("timeCreated") or 0,
                    "versoes": len(itens)})
    out.sort(key=lambda x: x["criado"], reverse=True)
    with _cat_lock:
        _cat[pid] = (time.time(), out)
    return out


def samply_catalogo(fresco=False, antes=None, falhas=None):
    """Todas as faixas de todos os projetos (para achar a referência de um beat do PC).
    Um projeto que não abriu entra com as faixas que tinha em `antes` (pid -> faixas) e com o erro em `falhas`."""
    from concurrent.futures import ThreadPoolExecutor

    def um(p):
        try:
            return samply_faixas(p["id"], p["nome"], fresco)
        except ErroServico as e:
            if falhas is not None:
                falhas[p["id"]] = e
            return (antes or {}).get(p["id"], [])
    with ThreadPoolExecutor(4) as ex:
        return [f for lote in ex.map(um, samply_projetos()) for f in lote]


def samply_link(pid, fid):
    url = samply(f"/projects/{quote(pid)}/files/{quote(fid)}/download")["url"]
    if urlsplit(url).scheme != "https":
        raise ErroServico("Samply returned an invalid audio link.")
    return url


def samply_renomear(pid, fid, atual, novo):
    caminho = f"/projects/{quote(pid)}/files/{quote(fid)}"
    agora = samply(caminho)["name"]
    if agora != atual:
        raise ErroServico("The name on Samply changed since the list was opened. Reload.", 409)
    if agora == novo:
        return False
    try:
        samply(caminho, {"name": novo})
    except ErroServico:
        if samply(caminho)["name"] != novo:
            raise
    with _cat_lock:
        _cat.pop(pid, None)
    return True


def baixar(url, limite):
    with urlopen(Request(url, headers={"User-Agent": "1ce-studio"}), timeout=300) as r:
        n = int(r.headers.get("Content-Length") or 0)
        if n > limite:
            raise ErroServico(f"File too large ({n // MB} MB; limit {limite // MB} MB).", 413)
        data = r.read(limite + 1)
    if len(data) > limite:
        raise ErroServico(f"File too large (limit {limite // MB} MB).", 413)
    return data


# ---------- Traktrain (só leitura) ----------
# API oficial deles: MCP por HTTP (https://traktrain.com/mcp/docs). O app lê a lista de faixas e mais nada: a única
# ferramenta chamada é a tracks_list, com o nome fixo em _TtSessao.pagina, e nenhuma função daqui aceita outro nome.
# O formato da resposta não está na documentação. Por isso o código aceita variações, mas qualquer dúvida sobre a
# lista estar inteira vira erro: uma lista pela metade faria o app dizer que falta um beat que está lá.
TRAKTRAIN = "https://traktrain.com/mcp/v1"
TT_CACHE = 600  # segundos que uma lista completa vale
TT_PAGINAS = 200  # limite de páginas por leitura (20 mil faixas)
TT_MAX = 16 * MB
TT_ERROS = {
    "UNAUTHORIZED": ("Traktrain rejected the key. Check it in Settings.", 401, "traktrain_key_rejected"),
    "INSUFFICIENT_API_KEY_SCOPE": ("This Traktrain key cannot read your tracks. Make a new key with the read permission.", 403,
                                   "traktrain_no_read"),
    "TERMS_ACCEPTANCE_REQUIRED": ("Traktrain needs you to accept its API terms first. Open Studio Settings → API & MCP on Traktrain.",
                                  409, "traktrain_terms"),
    "PAID_PLAN_REQUIRED": ("Your Traktrain plan does not allow this right now.", 403, "traktrain_plan"),
    "MONTHLY_QUOTA_EXCEEDED": ("Your Traktrain plan does not allow this right now.", 403, "traktrain_plan"),
    "API_RATE_LIMIT_EXCEEDED": ("", 429, "traktrain_rate_limited"),
}
TT_HTTP = {401: "UNAUTHORIZED", 428: "TERMS_ACCEPTANCE_REQUIRED", 429: "API_RATE_LIMIT_EXCEEDED"}
TT_STATUS = {"published": "publicado", "public": "publicado", "live": "publicado", "active": "publicado", "draft": "rascunho",
             "private": "privado", "hidden": "privado", "unlisted": "nao_listado", "not_listed": "nao_listado"}
TT_APAGADO = {"deleted", "trashed", "trash", "removed"}
TT_KIT = re.compile(r"\b(?:drum|loop|sample|midi|one[ -]?shot)s?[ -]?(?:kit|pack)s?\b", re.I)
_tt = {"dono": None, "t": 0, "v": None, "pausa": (None, 0), "g": 0}
_tt_lock = threading.Lock()


class _SemDesvio(HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None  # a chave só vai para o endereço oficial


_tt_abre = build_opener(_SemDesvio)


def _tt_formato():
    return ErroServico("Traktrain sent the list in a format this app does not know yet.", 502, "traktrain_format")


def _tt_incompleta():
    return ErroServico("Traktrain did not send the full list.", 502, "traktrain_incomplete")


def _tt_dono(token):
    return hashlib.sha256(token.encode()).hexdigest()


def _tt_pausa(token):
    """O Traktrain pediu uma pausa? Até ela acabar nenhuma chamada sai."""
    dono, ate = _tt["pausa"]
    falta = ate - time.time()
    if dono == _tt_dono(token) and falta > 0:
        m = max(1, -(-int(falta) // 60))
        raise ErroServico(f"Traktrain asked for a pause (too many requests). Try again in {m} {'minute' if m == 1 else 'minutes'}.",
                          429, "traktrain_rate_limited", 429)


def _tt_espera(valor):
    """Retry-After em segundos (número ou data). Sem ele, um minuto."""
    try:
        s = int(valor)
    except (TypeError, ValueError):
        try:
            s = parsedate_to_datetime(valor).timestamp() - time.time()
        except (TypeError, ValueError):
            s = 60
    return min(max(s, 1), 24 * 3600)


def _tt_erro(token, corpo, http=None, espera=None):
    """Erro do Traktrain (HTTP, JSON-RPC ou da ferramenta) no texto do app. O texto deles não vai para a tela."""
    achados, fila = [], [corpo]
    while fila:
        x = fila.pop(0)
        if isinstance(x, dict):
            achados += [x[k] for k in ("error", "errorCode", "code", "message") if isinstance(x.get(k), str)]
            fila += [x[k] for k in ("error", "data") if isinstance(x.get(k), dict)]
    texto = " ".join(achados)
    codigo = next((c for c in TT_ERROS if re.search(rf"\b{c}\b", texto)), TT_HTTP.get(http))
    if codigo == "API_RATE_LIMIT_EXCEEDED":
        _tt["pausa"] = (_tt_dono(token), time.time() + _tt_espera(espera))
        _tt_pausa(token)  # já sai daqui com o erro da pausa
    if codigo:
        msg, code, nosso = TT_ERROS[codigo]
        return ErroServico(msg, code, nosso, http or code)
    return ErroServico("Traktrain is not answering right now. Try again in a minute.", 502, "traktrain_unavailable", http,
                       {"fim": http in (400, 404) or bool(re.search(r"\b(?:VALIDATION_ERROR|NOT_FOUND)\b", texto))})


def _tt_json(r, ident):
    """A mensagem com este id, numa resposta JSON ou num fluxo de eventos (SSE)."""
    def minha(texto):
        m = json.loads(texto or "null")
        return next((x for x in (m if isinstance(m, list) else [m])
                     if isinstance(x, dict) and ("result" in x or "error" in x) and x.get("id") in (ident, None)), None)
    if "text/event-stream" not in (r.headers.get("Content-Type") or "").lower():
        corpo = r.read(TT_MAX + 1)
        return minha(corpo.decode("utf-8")) if len(corpo) <= TT_MAX else None
    dados, lidos = [], 0
    while lidos <= TT_MAX:
        linha = r.readline(TT_MAX + 1)
        lidos += len(linha)
        texto = linha.decode("utf-8").rstrip("\r\n")
        if texto.startswith("data:"):
            dados.append(texto[5:].removeprefix(" "))
        elif not texto and dados:
            m, dados = minha("\n".join(dados)), []
            if m:
                return m
        if not linha:
            return None
    return None


class _TtSessao:
    """Uma conversa MCP: apresenta o app e depois só pergunta. Vive durante uma leitura da lista."""

    def __init__(self, token):
        self.token, self.sid, self.n = token, None, 0
        self._pede("initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                  "clientInfo": {"name": "1ce-studio", "version": "1"}})
        self._pede("notifications/initialized", aviso=True)

    def _pede(self, metodo, params=None, aviso=False):
        _tt_pausa(self.token)
        msg = {"jsonrpc": "2.0", "method": metodo}
        if params is not None:
            msg["params"] = params
        if not aviso:
            self.n += 1
            msg["id"] = self.n
        req = Request(TRAKTRAIN, data=json.dumps(msg).encode(), method="POST", headers={
            "User-Agent": "1ce-studio", "Content-Type": "application/json", "Accept": "application/json, text/event-stream"})
        req.add_unredirected_header("Authorization", "Bearer " + self.token)
        if self.sid:
            req.add_header("Mcp-Session-Id", self.sid)
        try:
            with _tt_abre.open(req, timeout=45) as r:
                self.sid = self.sid or r.headers.get("Mcp-Session-Id")
                if aviso:
                    return None
                m = _tt_json(r, self.n)
        except HTTPError as e:
            try:
                corpo = json.loads(e.read(4000) or b"{}")
            except (ValueError, OSError, HTTPException):
                corpo = {}
            raise _tt_erro(self.token, corpo, e.code, e.headers.get("Retry-After")) from None
        except ValueError:
            raise _tt_formato() from None
        except (OSError, HTTPException):
            raise ErroServico("No connection to Traktrain.", 503, "traktrain_unavailable") from None
        if not m:
            raise _tt_formato()
        if "error" in m:
            raise _tt_erro(self.token, m)
        return m["result"]

    def opcoes(self):
        """Os parâmetros que a tracks_list aceita hoje, ditos pelo próprio servidor."""
        cursor = None
        for _ in range(20):
            r = self._pede("tools/list", {"cursor": cursor} if cursor else {})
            for t in r.get("tools") or []:
                if t.get("name") == "tracks_list":
                    return (t.get("inputSchema") or {}).get("properties") or {}
            cursor = r.get("nextCursor")
            if not cursor:
                break
        raise _tt_formato()

    def pagina(self, args):
        r = self._pede("tools/call", {"name": "tracks_list", "arguments": args})
        d = r.get("structuredContent")
        texto = next((c["text"] for c in r.get("content") or [] if c.get("type") == "text"), None)
        if not isinstance(d, (dict, list)):
            try:
                d = json.loads(texto or "null")
            except ValueError:
                d = None
        if r.get("isError"):
            raise _tt_erro(self.token, d if isinstance(d, dict) else {"error": texto})
        if isinstance(d, dict) and isinstance(d.get("error") or d.get("errorCode"), (str, dict)):
            raise _tt_erro(self.token, d)
        return d


def _tt_campo(d, *nomes):
    return next((d[n] for n in nomes if d.get(n) is not None), None)


def _tt_inteiro(v):
    if isinstance(v, str) and v.isdigit():
        v = int(v)
    return v if type(v) is int and v >= 0 else None


def _tt_le_pagina(d):
    """(itens, total, acabou, número da página). total e acabou ficam None quando o Traktrain não diz."""
    if isinstance(d, list):
        return d, None, None, None
    if not isinstance(d, dict):
        raise _tt_formato()
    nomes = ("tracks", "items", "results", "data")
    chave_ = next((k for k in nomes if isinstance(d.get(k), list)), None)
    dentro = None
    if not chave_:  # {"data": {"tracks": [...], "total": 3}}
        dentro = next((d[k] for k in ("data", "result", "tracks") if isinstance(d.get(k), dict)), None)
        chave_ = next((k for k in nomes if isinstance((dentro or {}).get(k), list)), None)
        if not chave_:
            raise _tt_formato()
    itens = (dentro or d)[chave_]
    m = {}
    for x in (d, dentro or {}):
        m.update({k: v for k, v in x.items() if k != chave_})
        for k in ("meta", "pagination", "pageInfo", "paging"):
            if isinstance(x.get(k), dict):
                m.update(x[k])
    total = _tt_inteiro(_tt_campo(m, "total", "totalCount", "totalItems", "totalTracks", "totalResults", "total_count"))
    pagina = _tt_inteiro(_tt_campo(m, "page", "currentPage", "pageNumber", "current_page"))
    paginas = _tt_inteiro(_tt_campo(m, "totalPages", "pageCount", "lastPage", "total_pages"))
    mais = _tt_campo(m, "hasMore", "hasNextPage", "hasNext", "has_more")
    acabou = None
    if isinstance(mais, bool):
        acabou = not mais
    elif "nextPage" in m:
        acabou = not m["nextPage"]
    elif paginas is not None and pagina:
        acabou = pagina >= paginas
    return itens, total, acabou, pagina


def _tt_escolhas(p):
    """Valores aceitos por um parâmetro: (lista, vai como lista?)."""
    for x in [p, *(p.get("anyOf") or p.get("oneOf") or [])]:
        if isinstance(x, dict):
            if isinstance(x.get("enum"), list):
                return [v for v in x["enum"] if isinstance(v, str)], False
            if isinstance((x.get("items") or {}).get("enum"), list):
                return [v for v in x["items"]["enum"] if isinstance(v, str)], True
    return [], False


def _tt_tipo(p):
    return {t for x in [p, *(p.get("anyOf") or p.get("oneOf") or [])] if isinstance(x, dict)
            for t in ([x.get("type")] if isinstance(x.get("type"), str) else x.get("type") or [])}


def _tt_simples(v):
    return re.sub(r"[\s-]+", "_", str(v).strip().lower())


def _tt_status(x, filtro=None):
    """'publicado', 'rascunho', 'privado', 'nao_listado', 'apagado' ou None (não informado). Vale o mais restrito."""
    vistos = [_tt_simples(x[k]) for k in ("status", "state", "visibility") if isinstance(x.get(k), str)]
    vistos += [w for w in ("draft", "private", "unlisted", "published", "deleted")
               if x.get("is" + w.capitalize()) is True or x.get(w) is True]
    if not vistos and filtro:
        vistos = [_tt_simples(filtro)]
    if x.get("deletedAt") or TT_APAGADO & set(vistos):
        return "apagado"
    ss = {TT_STATUS.get(v) for v in vistos}
    return next((s for s in ("rascunho", "privado", "nao_listado", "publicado") if s in ss), None)


def _tt_kit(x):
    marcas = [x[k] for k in ("drumKit", "isDrumKit", "isKit", "drum_kit", "is_drum_kit") if k in x]
    tipo = _tt_campo(x, "type", "trackType", "productType", "kind")
    if isinstance(tipo, str) and re.search(r"kit|pack", tipo, re.I):
        return True
    return any(marcas) if marcas else bool(TT_KIT.search(str(_tt_campo(x, "title", "name") or "")))


def _tt_varre(s, args, inicio, itens, filtro=None):
    """Lê todas as páginas de um filtro. Só volta sem erro se a lista acabou e a conta fecha com o total informado."""
    vistos, total, p = set(), None, None
    for volta in range(TT_PAGINAS):
        try:
            lote, t, acabou, eco = _tt_le_pagina(s.pagina(args if p is None else {**args, "page": p}))
        except ErroServico as e:
            # pedir a página depois da última pode dar erro; só vale como fim se a conta já fechou
            if p is not None and (e.dados or {}).get("fim") and total is not None and len(vistos) == total:
                return
            raise
        total = max(total or 0, t) if t is not None else total  # uma página vazia pode vir com total 0
        novos = 0
        for x in lote:
            ident = _tt_campo(x, "id", "_id", "trackId", "uuid", "slug") if isinstance(x, dict) else None
            nome = next((k for k in ("title", "name", "trackTitle", "trackName") if k in x), None) if ident is not None else None
            if not nome:
                raise _tt_formato()
            if str(ident) not in vistos:
                vistos.add(str(ident))
                novos += 1
                itens.setdefault(str(ident), (x, str(x[nome] or "").strip(), filtro))
        if acabou or not lote:
            # uma primeira página vazia, sem total nem aviso de fim, não prova que a conta está vazia
            if acabou is False or (total is not None and len(vistos) != total) or (not vistos and total is None and not acabou):
                raise _tt_incompleta()
            return
        if p is None:
            # sem saber se eles contam de 0 ou de 1, a próxima é a 1: se vier igual à primeira, eles contam de 1
            inicio = eco if eco is not None else inicio
            p = 1 if inicio is None else inicio + 1
            sonda = inicio is None
            continue
        if not novos and not (sonda and volta == 1):
            if total is not None and len(vistos) == total:
                return  # depois do fim eles repetem a última página
            raise _tt_incompleta()
        p += 1
    raise _tt_incompleta()


def _tt_ler(token):
    s = _TtSessao(token)
    op = s.opcoes()
    op = {k: v for k, v in op.items() if isinstance(v, dict)}
    args = {}
    if "perPage" in op or not op:
        args["perPage"] = min(100, _tt_inteiro(op.get("perPage", {}).get("maximum")) or 100)
    if "boolean" in _tt_tipo(op.get("drumKit", {})):
        args["drumKit"] = False
    pg = op.get("page", {})
    inicio = next((v for v in (_tt_inteiro(pg.get("default")), _tt_inteiro(pg.get("minimum"))) if v is not None), None)
    # todos os status: um valor "all" se existir; senão uma passada por status. Sem opções, vale o padrão deles
    valores, em_lista = _tt_escolhas(op.get("status", {}))
    valores = [v for v in valores if _tt_simples(v) not in TT_APAGADO]
    todos = next((v for v in valores if _tt_simples(v) in ("all", "any")), None)
    if todos or not valores:
        passadas = [({"status": [todos] if em_lista else todos} if todos else {}, None)]
    elif em_lista:
        passadas = [({"status": valores}, None)]
    else:
        passadas = [({"status": v}, v) for v in valores]
    for _ in range(2):
        itens = {}
        for extra, filtro in passadas:
            _tt_varre(s, {**args, **extra}, inicio, itens, filtro)
        faixas = [{"id": i, "titulo": nome, "status": _tt_status(x, filtro), "kit": _tt_kit(x), "bpm": _tt_bpm(x), "tom": _tt_tom(x)}
                  for i, (x, nome, filtro) in itens.items()]
        # a lista vem resumida por padrão; se ela não traz o status, pede a completa
        if not faixas or any(f["status"] for f in faixas) or "boolean" not in _tt_tipo(op.get("compact", {})):
            break
        args["compact"] = False
    beats = [f for f in faixas if not f.pop("kit") and f["status"] != "apagado"]
    certo = bool(valores) or any(f["status"] not in (None, "publicado") for f in beats)
    return {"beats": beats, "aviso": None if certo or not beats else
            "Traktrain did not say if this list includes drafts and private tracks."}


def _tt_bpm(x):
    v = _tt_campo(x, "bpm", "tempo")
    try:
        v = round(float(v))
    except (TypeError, ValueError, OverflowError):
        return None
    return v if 40 <= v <= 250 else None


def _tt_tom(x):
    v = _tt_campo(x, "key", "musicalKey", "keySignature")
    return v.strip() if isinstance(v, str) else None


def traktrain_beats(token=None):
    """{'beats': [{id, titulo, status, bpm, tom}], 'aviso'} da lista inteira. Falhou ou veio pela metade: ErroServico."""
    token = token or chave("traktrain")
    with _tt_lock:
        g = _tt["g"]
        if _tt["v"] and _tt["dono"] == _tt_dono(token) and time.time() - _tt["t"] < TT_CACHE:
            return _tt["v"]
        for tentativa in (1, 2):
            try:
                v = _tt_ler(token)
                break
            except ErroServico as e:
                # a lista pode ter mudado no meio da leitura: uma segunda tentativa, do começo
                if e.codigo != "traktrain_incomplete" or tentativa == 2:
                    raise
            except (AttributeError, KeyError, TypeError, ValueError):
                raise _tt_formato() from None
        if g == _tt["g"]:
            _tt.update(dono=_tt_dono(token), t=time.time(), v=v)
        return v


def traktrain_testar(token):
    # o cartão oficial diz "prefix trk_live_": https://traktrain.com/.well-known/mcp/server-card.json
    # assim uma chave colada de outro serviço não sai deste PC
    if not token.startswith("trk_"):
        raise ValueError("This is not a Traktrain API key (they start with trk_). Copy it from Studio Settings → API & MCP on Traktrain.")
    try:
        return {"beats": len(traktrain_beats(token)["beats"])}
    except ErroServico as e:
        if e.codigo in ("traktrain_incomplete", "traktrain_format"):
            return {}  # a chave serve; o problema da lista aparece na aba Beats
        raise


def traktrain_esquecer():
    """Sem esperar uma leitura em andamento: o que ela trouxer depois disto não fica guardado."""
    _tt.update(dono=None, t=0, v=None, g=_tt["g"] + 1)


# ---------- 1CE ----------
def onece(path, body=None, method=None, token=None, raw=False, timeout=60, servico="1CE"):
    if token:
        return _req(ONECE + path, token, body=body, method=method, raw=raw, timeout=timeout, servico=servico)
    return _com_sessao(lambda t: _req(ONECE + path, t, body=body, method=method, raw=raw, timeout=timeout, servico=servico))


def onece_testar(token):
    it = _req(ONECE + "/api/library/files/items", token, servico="1CE")
    return {"beats": len(it.get("beats") or [])}


_itens = {"t": 0, "v": None, "g": 0}
# A 1CE já sabe o que é "som com voz"? Só depois do deploy da fase 1. Antes disso, um trackType 'song'
# seria ignorado e o arquivo viraria beat, então o app só envia músicas quando tem certeza.
_suporte = {"v": None}


def onece_beats(fresco=False):
    v, g = _itens["v"], _itens["g"]
    if fresco or not v or time.time() - _itens["t"] > 60:
        v = onece("/api/library/files/items").get("beats") or []
        if g == _itens["g"]:
            _itens.update(v=v, t=time.time())
        if v:
            _suporte["v"] = "track_type" in v[0]
    return v


def onece_esquecer():
    """Sem esperar uma leitura em andamento: o que ela trouxer depois disto não fica guardado."""
    _itens.update(v=None, g=_itens["g"] + 1)


def onece_suporta_musica(fresco=False):
    """True: a 1CE guarda músicas com voz. False: ainda não. None: não deu para saber (biblioteca vazia ou sem conexão)."""
    if fresco or _suporte["v"] is None:
        try:
            onece_beats(fresco=fresco)
        except ErroServico:
            pass
    return _suporte["v"]


def tipo_1ce(item):
    return "song" if (item or {}).get("track_type") == "song" else "beat"


MIME = {".wav": "audio/wav", ".mp3": "audio/mpeg", ".zip": "application/zip"}


def onece_enviar(tipo, nome, data):
    mime = MIME.get(os.path.splitext(nome)[1].lower())
    if not mime:
        raise ErroServico("Format not accepted (the app uploads WAV, MP3 and ZIP).", 415)
    up = onece("/api/library/files/init", {"kind": tipo, "name": nome, "contentType": mime, "size": len(data),
                                           "sha256": hashlib.sha256(data).hexdigest()})
    fid = int(up["id"])
    if not up.get("reused"):
        _req(up["uploadUrl"], data=data, method="PUT", headers={"Content-Type": mime}, raw=True, timeout=1800, servico="1CE")
        onece(f"/api/library/files/{fid}/complete", method="POST")
    return fid


def onece_criar_beat(titulo, audio_id, stems_id=None, tipo="beat", base=None, artista=None):
    """Cria o item na biblioteca da 1CE. tipo 'song' = som com voz: nunca leva stems (decisão 4 da proposta)."""
    body = {"title": titulo, "audioFileId": audio_id, "expectedTrackType": tipo}
    if tipo == "song":
        if stems_id:
            raise ErroServico("A song with vocals does not take the beat's stems.", 400)
        if onece_suporta_musica() is not True:
            raise ErroServico("1CE is not ready for songs with vocals yet. The song waits for the 1CE update.", 409)
        body["trackType"] = "song"
        if base:
            body["baseBeatId"] = base
        if artista:
            body["artistName"] = artista[:80]
    elif stems_id:
        body["stemsFileId"] = stems_id
    item = onece("/api/library/files/beats", body)
    if item.get("trackType"):
        _suporte["v"] = True
    if tipo == "song" and item.get("trackType") != "song":
        # sem o trackType de volta não dá para garantir que virou música: melhor parar e avisar
        onece_esquecer()
        raise ErroServico("1CE did not confirm the song type. Check the item on 1CE before sending more songs.", 502)
    if stems_id and item.get("reused"):
        onece(f"/api/library/projects/beat/{item['id']}/stems-attach",
              {"stemsFileId": stems_id, "expectedTrackType": "beat"}, "POST")
    onece_esquecer()
    return item


def onece_anexar_stems(beat_id, stems_id):
    onece(f"/api/library/projects/beat/{beat_id}/stems-attach", {"stemsFileId": stems_id, "expectedTrackType": "beat"}, "POST")
    onece_esquecer()


def onece_editar(item_id, body):
    """PATCH de um item da biblioteca (um grupo de campos por vez: tipo/base/artista ou stems)."""
    if onece_suporta_musica() is not True:
        raise ErroServico("1CE is not ready for songs with vocals yet. Try again after the 1CE update.", 409)
    r = onece(f"/api/library/projects/beat/{quote(str(item_id))}", body, "PATCH")
    onece_esquecer()
    return (r or {}).get("project") or {}


def abrir_audio(url, token=None, rng=None, servico="service"):
    """Abre um áudio remoto para tocar pelo Studio (mesma origem). A chave nunca segue um redirecionamento."""
    req = Request(url, headers={"User-Agent": "1ce-studio"})
    if token:
        req.add_unredirected_header("Authorization", "Bearer " + token)
    if rng:
        req.add_header("Range", rng)
    try:
        return urlopen(req, timeout=60)
    except HTTPError as e:
        if e.code == 416:
            raise ErroServico("Audio range is outside the file.", 416)
        x = _erro_http(e, servico)
        if x.code == 404 and not x.codigo:
            x = ErroServico(f"{servico} could not find this audio.", 404)
        elif x.code == 502:
            x = ErroServico(f"{servico} answered {e.code}.", 502, x.codigo)
        raise x
    except (URLError, TimeoutError, ConnectionError):
        raise ErroServico(f"No connection to {servico}.", 503)


def onece_stream(path, rng=None, servico="1CE"):
    """Áudio da API da 1CE (biblioteca ou Google Drive pela 1CE) com Range, renovando o login se preciso."""
    return _com_sessao(lambda t: abrir_audio(ONECE + path, t, rng, servico))


def onece_audio_stream(file_id, rng=None):
    return onece_stream(f"/api/library/files/audio/{int(file_id)}", rng)


def samply_audio_stream(pid, fid, rng=None):
    return abrir_audio(samply_link(pid, fid), None, rng, "Samply")


def onece_audio(file_id):
    return onece(f"/api/library/files/audio/{int(file_id)}", raw=True, timeout=300)
