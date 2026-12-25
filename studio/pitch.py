# Pitch: o CRM de DMs do Instagram. Guarda só neste PC (dados/pitch.json) as pessoas com quem você já conversa
# por DM e os links privados da 1CE que mandou para cada uma.
# Versão manual: o app cria o link na 1CE, copia a mensagem e abre a conversa; você cola e envia no Instagram.
# A API da Meta (caixa de entrada e envio pelo app) entra depois sem mudar estes dados: "canal" no envio,
# "igsid" no contato e "meta" no topo já existem para isso (docs/pitch.md).
import json, os, re, threading, time, uuid
from urllib.parse import quote, urlsplit

import biblioteca as bib
import servicos as sv
import sessao

ARQ = os.path.join(bib.DADOS, "pitch.json")
VERSAO = 1
_lock = threading.Lock()

ETAPAS = ("new", "sent", "replied", "interested", "placed", "passed")
TIPOS = ("artist", "producer")
KINDS = ("beat", "pack")
ACOES = ("enviado", "desfazer", "descartar")
IG_RE = re.compile(r"^[a-z0-9._]{1,30}$")
UUID_RE = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
TOKEN_RE = re.compile(r"^[A-Za-z0-9_-]{43}$")
ID_RE = re.compile(r"^[0-9a-f]{12}$")
HOSTS_IG = {"instagram.com", "www.instagram.com", "m.instagram.com"}
# caminhos do instagram.com que não são perfis (um link de post colado no lugar do @)
NAO_PERFIL = {"p", "reel", "reels", "tv", "stories", "explore", "direct", "accounts", "about", "legal", "developer"}
MAX_CONTATOS, MAX_ENVIOS, MAX_LOOPS = 5000, 50000, 200
MAX_MSG, MAX_MODELO = 2000, 1000
# {name} vira o nome (ou o @), {title} o nome do beat ou pack e {link} o link privado da 1CE
MODELOS = {
    "beat": "Hey {name}, made this one with you in mind: {title}\n{link}",
    "pack": "Hey {name}, put together some loops you might like: {title}\n{link}",
    "loop": "Hey {name}, I used your loop on this one: {title}\n{link}",
}
# a rota da 1CE que cria um link privado de um beat ou pack; cada chamada cria um link novo
ROTA_LINK = "/api/public/share/{kind}/{item}"
# aberturas, plays e downloads por link (até 100 tokens por pedido, 120 pedidos por minuto)
ROTA_ABERTURAS = "/api/sharing/links/opens"
LOTE_ABERTURAS, MAX_ABERTURAS = 100, 300  # só os links mais recentes: no máximo 3 pedidos por leitura
TOKEN_URL_RE = re.compile(r"/shared/([A-Za-z0-9_-]{43})$")
# as conversas do Instagram passam pela 1CE (contrato T191) e nunca são guardadas aqui
ROTA_IG = "/api/instagram/inbox/"
IG_ID_RE = re.compile(r"[A-Za-z0-9_=-]{1,512}")
IG_CURSOR_RE = re.compile(r"[A-Za-z0-9_=-]{1,1024}")
_itens = {"t": 0, "v": None}
_abert = {"t": 0, "v": None}


def _vazio():
    return {"v": VERSAO, "contatos": [], "envios": [], "modelos": dict(MODELOS), "meta": {"conectado": False}}


def _ler():
    if not os.path.exists(ARQ):
        return _vazio()
    try:
        with open(ARQ, encoding="utf-8-sig") as f:
            d = json.load(f)
    except (OSError, ValueError):
        d = None
    if not isinstance(d, dict) or not isinstance(d.get("contatos"), list) or not isinstance(d.get("envios"), list):
        # nunca grava por cima de uma lista que não deu para ler
        raise sv.ErroServico("Could not read your Pitch list (dados/pitch.json). Nothing was changed.", 500)
    m = d.get("modelos") if isinstance(d.get("modelos"), dict) else {}
    d["modelos"] = {k: m[k] if isinstance(m.get(k), str) else v for k, v in MODELOS.items()}
    if not isinstance(d.get("meta"), dict):
        d["meta"] = {"conectado": False}
    return d


def _gravar(d):
    bib.gravar_json(ARQ, d)


def publico(d=None):
    d = d or _ler()
    envios = sorted((e for e in d["envios"] if e.get("status") != "discarded"), key=lambda e: e.get("criado") or 0, reverse=True)
    return {"contatos": d["contatos"], "envios": envios, "modelos": d["modelos"], "meta": d["meta"],
            "etapas": list(ETAPAS), "tipos": list(TIPOS)}


def estado():
    with _lock:
        return publico()


# ---------- validação ----------
def ig_de(texto):
    """O @ do Instagram a partir do que a pessoa colou: @nome, nome, link do perfil ou link da conversa (ig.me/m/nome)."""
    s = str(texto or "").strip()
    if "/" in s or s.lower().startswith(("http", "www.", "instagram.com", "ig.me")):
        u = urlsplit(s if "://" in s else "https://" + s)
        host = (u.hostname or "").lower()
        partes = [p for p in u.path.split("/") if p]
        if (host == "ig.me" or host in HOSTS_IG) and len(partes) >= 2 and partes[0] == "m":
            partes = partes[1:]
        elif host not in HOSTS_IG or not partes:
            raise ValueError("Use the Instagram @username or the profile link.")
        if partes[0].lower() in NAO_PERFIL:
            raise ValueError("That is a post or page link. Use the profile link or the @username.")
        s = partes[0]
    s = s.lstrip("@").lower()
    if not IG_RE.match(s):
        raise ValueError("Instagram usernames use letters, numbers, dots and underscores (up to 30).")
    return s


def _linha(v, n, campo):
    s = re.sub(r"\s+", " ", str(v or "")).strip()
    if len(s) > n:
        raise ValueError(f"{campo} is too long (up to {n} characters).")
    return s


def _bloco(v, n, campo):
    s = str(v or "").replace("\r\n", "\n").replace("\r", "\n").strip()
    if len(s) > n:
        raise ValueError(f"{campo} is too long (up to {n} characters).")
    return s


def _contato(d, cid, ativo=False):
    c = next((x for x in d["contatos"] if x.get("id") == str(cid or "")), None)
    if not c:
        raise sv.ErroServico("This contact is not in your list anymore.", 404)
    if ativo and c.get("arquivado"):
        raise ValueError(f"@{c['ig']} is archived. Restore the contact first.")
    return c


def _envio(d, eid):
    e = next((x for x in d["envios"] if x.get("id") == str(eid or "")), None)
    if not e:
        raise sv.ErroServico("This send is not in your history anymore.", 404)
    return e


def _loops(v):
    if not isinstance(v, list):
        raise ValueError("Invalid request.")
    out, vistos = [], set()
    for x in v:
        if not isinstance(x, dict):
            raise ValueError("Invalid request.")
        item = str(x.get("item") or "").lower()
        if not UUID_RE.match(item):
            raise ValueError("Choose the beats from your 1CE library.")
        if item not in vistos:
            vistos.add(item)
            out.append({"item": item, "titulo": _linha(x.get("titulo"), 200, "Title") or "Untitled"})
    if len(out) > MAX_LOOPS:
        raise ValueError(f"Up to {MAX_LOOPS} beats per producer.")
    return out


# ---------- contatos ----------
def salvar_contato(body):
    """Cria (sem id) ou edita (com id) um contato. Só entra quem já conversa com você por DM."""
    agora = int(time.time())
    with _lock:
        d = _ler()
        c = _contato(d, body["id"]) if body.get("id") else None
        if c is None and body.get("conversa") is not True:
            raise ValueError("Add only people you already talk to in Instagram DMs.")
        if c is None or "ig" in body:
            ig = ig_de(body.get("ig"))
            outro = next((x for x in d["contatos"] if x.get("ig") == ig and x is not c), None)
            if outro and c is None and outro.get("arquivado"):
                c = outro  # já esteve na lista: volta do arquivo em vez de duplicar
                c["arquivado"] = None
            elif outro:
                raise ValueError(f"@{ig} is already in your list.")
            if c is None:
                if len(d["contatos"]) >= MAX_CONTATOS:
                    raise ValueError(f"Your list is full ({MAX_CONTATOS} contacts).")
                c = {"id": uuid.uuid4().hex[:12], "ig": ig, "nome": "", "tipo": "artist", "etapa": "new", "nota": "",
                     "loops": [], "criado": agora, "conversa": agora, "arquivado": None, "igsid": None}
                d["contatos"].append(c)
            c["ig"] = ig
        if "nome" in body:
            c["nome"] = _linha(body.get("nome"), 80, "Name")
        if "tipo" in body:
            if body["tipo"] not in TIPOS:
                raise ValueError("Choose artist or producer.")
            c["tipo"] = body["tipo"]
        if "etapa" in body:
            if body["etapa"] not in ETAPAS:
                raise ValueError("Unknown stage.")
            c["etapa"] = body["etapa"]
        if "nota" in body:
            c["nota"] = _bloco(body.get("nota"), 1000, "Note")
        if "loops" in body:
            c["loops"] = _loops(body["loops"])
        c["atualizado"] = agora
        _gravar(d)
        return {"contato": c, **publico(d)}


def arquivar(body):
    """Arquivar tira o contato da lista sem apagar nada; restaurar traz de volta com o histórico."""
    with _lock:
        d = _ler()
        c = _contato(d, body.get("id"))
        c["arquivado"] = int(time.time()) if body.get("arquivar") is not False else None
        c["atualizado"] = int(time.time())
        _gravar(d)
        return publico(d)


def modelos(body):
    with _lock:
        d = _ler()
        for k in MODELOS:
            if k in body:
                d["modelos"][k] = _bloco(body[k], MAX_MODELO, "Message") or MODELOS[k]
        _gravar(d)
        return publico(d)


# ---------- links e envios ----------
def _rascunho(d, cid, kind, item):
    return next((e for e in reversed(d["envios"]) if e.get("contato") == cid and e.get("kind") == kind
                 and e.get("item") == item and e.get("status") == "draft" and e.get("url")), None)


def _novo_link(kind, item):
    r = sv.onece(ROTA_LINK.format(kind=kind, item=item), body={}, method="POST")
    r = r if isinstance(r, dict) else {}
    token = r.get("token")
    if not token and isinstance(r.get("url"), str):
        m = re.fullmatch(r"/shared/([A-Za-z0-9_-]{43})", urlsplit(r["url"]).path)
        token = m.group(1) if m else None
    if not isinstance(token, str) or not TOKEN_RE.match(token):
        raise sv.ErroServico("1CE did not return a valid link. Nothing was sent.", 502)
    # o endereço é sempre o site da 1CE deste app, nunca um que veio na resposta
    return f"{sessao.WEB}/shared/{token}"


def criar_link(body):
    """O link privado da 1CE para um contato e um beat/pack. Um rascunho do mesmo par reaproveita o link."""
    cid, kind, item = str(body.get("contato") or ""), str(body.get("kind") or ""), str(body.get("item") or "").lower()
    if kind not in KINDS:
        raise ValueError("Choose a beat or a pack.")
    if not UUID_RE.match(item):
        raise ValueError("Choose a beat or pack from your 1CE library.")
    titulo = _linha(body.get("titulo"), 200, "Title") or "Untitled"
    with _lock:
        d = _ler()
        _contato(d, cid, ativo=True)
        e = _rascunho(d, cid, kind, item)
        if e:
            return {"envio": e, "novo": False, **publico(d)}
    url = _novo_link(kind, item)  # fora do lock: a 1CE pode demorar
    with _lock:
        d = _ler()
        _contato(d, cid, ativo=True)
        e = _rascunho(d, cid, kind, item)
        if not e:
            if len(d["envios"]) >= MAX_ENVIOS:
                raise ValueError("Your send history is full.")
            e = {"id": uuid.uuid4().hex[:12], "contato": cid, "kind": kind, "item": item, "titulo": titulo, "url": url,
                 "mensagem": "", "status": "draft", "canal": "manual", "criado": int(time.time()), "aberto": None,
                 "enviado": None, "etapa_antes": None}
            d["envios"].append(e)
            _gravar(d)
        return {"envio": e, "novo": True, **publico(d)}


def _abrir_no_navegador(url):
    if os.name == "nt":
        os.startfile(url)
    else:
        import webbrowser
        webbrowser.open(url)


def abrir(body):
    """Abre a conversa com o contato no Instagram (navegador ou app) e guarda a mensagem que foi copiada.
    Só com "ig" (alguém do Inbox que não está nos contatos), abre a conversa sem guardar nada."""
    if "contato" not in body and "ig" in body:
        ig = body["ig"].lower() if isinstance(body["ig"], str) else ""
        return _abrir_ig(ig)
    with _lock:
        d = _ler()
        c = _contato(d, body.get("contato"), ativo=True)
        if body.get("envio"):
            e = _envio(d, body["envio"])
            if e.get("contato") != c["id"]:
                raise ValueError("Invalid request.")
            if "mensagem" in body:
                e["mensagem"] = _bloco(body["mensagem"], MAX_MSG, "Message")
            e["aberto"] = int(time.time())
            _gravar(d)
        ig = c["ig"]
    return _abrir_ig(ig)


def _abrir_ig(ig):
    if not IG_RE.fullmatch(ig):
        raise ValueError("Invalid Instagram username.")
    url = "https://ig.me/m/" + ig
    _abrir_no_navegador(url)
    return {"ok": True, "url": url}


def marcar(body):
    """enviado: você mandou no Instagram (o contato novo passa para "sent"). desfazer: volta a rascunho.
    descartar: esconde um rascunho que não vai ser mandado (o registro continua no arquivo)."""
    acao = body.get("acao")
    if acao not in ACOES:
        raise ValueError("Invalid request.")
    agora = int(time.time())
    with _lock:
        d = _ler()
        e = _envio(d, body.get("id"))
        c = _contato(d, e.get("contato"))
        if acao == "enviado":
            if e.get("status") != "sent":
                e.update(status="sent", enviado=agora)
                if c.get("etapa") == "new":
                    e["etapa_antes"], c["etapa"] = "new", "sent"
                    c["atualizado"] = agora
        elif acao == "desfazer":
            if e.get("status") == "sent":
                e.update(status="draft", enviado=None)
                if e.get("etapa_antes") and c.get("etapa") == "sent":
                    c["etapa"] = e["etapa_antes"]
                    c["atualizado"] = agora
                e["etapa_antes"] = None
        else:
            if e.get("status") != "draft":
                raise ValueError("Only a link you have not sent can be discarded.")
            e["status"] = "discarded"
        _gravar(d)
        return publico(d)


# ---------- biblioteca da 1CE ----------
def itens(fresco=False):
    """Beats e packs da biblioteca da 1CE para escolher o que mandar (só o que a tela precisa)."""
    if fresco or not _itens["v"] or time.time() - _itens["t"] > 60:
        r = sv.onece("/api/library/files/items")
        r = r if isinstance(r, dict) else {}
        beats = [{"id": str(b["id"]).lower(), "title": str(b.get("title") or "Untitled")[:200],
                  "created_at": str(b.get("created_at") or ""), "song": b.get("track_type") == "song",
                  "artist": str(b.get("artist_name") or "")[:80]}
                 for b in r.get("beats") or [] if isinstance(b, dict) and UUID_RE.match(str(b.get("id") or "").lower())]
        packs = [{"id": str(p["id"]).lower(), "title": str(p.get("title") or "Untitled")[:200],
                  "created_at": str(p.get("created_at") or ""), "tracks": int(p.get("track_count") or 0)}
                 for p in r.get("packs") or [] if isinstance(p, dict) and UUID_RE.match(str(p.get("id") or "").lower())]
        _itens.update(t=time.time(), v={"beats": beats, "packs": packs})
    return _itens["v"]


def _n(v):
    return v if isinstance(v, int) and not isinstance(v, bool) and v >= 0 else 0


def _quando(v):
    return v[:40] if isinstance(v, str) and v else None


def aberturas(fresco=False):
    """O que aconteceu em cada link mandado: aberturas, plays e downloads (visitas suas não contam).
    Sem a rota na 1CE (antes da atualização dela) volta disponivel=False e a tela só não mostra os números."""
    if not fresco and _abert["v"] is not None and time.time() - _abert["t"] < 60:
        return _abert["v"]
    with _lock:
        d = _ler()
    envs = sorted((e for e in d["envios"] if e.get("status") in ("draft", "sent")),
                  key=lambda e: e.get("criado") or 0, reverse=True)
    por_token = {}
    for e in envs:
        m = TOKEN_URL_RE.search(str(e.get("url") or ""))
        if m and (m.group(1) in por_token or len(por_token) < MAX_ABERTURAS):
            por_token.setdefault(m.group(1), []).append(e["id"])
    tokens, links = list(por_token), {}
    try:
        for i in range(0, len(tokens), LOTE_ABERTURAS):
            lote = tokens[i:i + LOTE_ABERTURAS]
            r = sv.onece(ROTA_ABERTURAS, body={"tokens": lote}, method="POST")
            lista = r.get("links") if isinstance(r, dict) and isinstance(r.get("links"), list) else []
            for x in lista:
                if not isinstance(x, dict) or x.get("token") not in lote or x.get("found") is not True:
                    continue  # link de outra conta ou que a 1CE não conhece: não mostra nada
                info = {"ativo": x.get("active") is True, "aberturas": _n(x.get("opens")), "aberto": _quando(x.get("lastOpenedAt")),
                        "plays": _n(x.get("plays")), "tocado": _quando(x.get("lastPlayedAt")), "downloads": _n(x.get("downloads"))}
                for eid in por_token[x["token"]]:
                    links[eid] = info
    except sv.ErroServico as e:
        fora = e.code == 404 or e.http in (403, 404, 405) or e.codigo == "desktop_route_forbidden"
        return {"disponivel": not fora, "links": {}, "erro": None if fora else str(e)}
    _abert.update(t=time.time(), v={"disponivel": True, "links": links, "erro": None})
    return _abert["v"]


# ---------- conversas do Instagram (só leitura) ----------
def _ig(rota):
    if not sessao.ativa():  # a 1CE recusa chaves de API nesta rota
        raise sv.ErroServico("Sign in to 1CE in Settings to see your Instagram conversations. A 1CE key cannot read them.",
                             409, "sign_in_required")
    r = sv.onece(ROTA_IG + rota, timeout=30)
    if not isinstance(r, dict):
        raise sv.ErroServico("1CE returned an unexpected answer.", 502)
    return r


def ig_status():
    return _ig("status")


def ig_conversas(after=""):
    if after and not IG_CURSOR_RE.fullmatch(after):
        raise ValueError("Invalid request.")
    return _ig("conversations" + ("?after=" + quote(after, safe="") if after else ""))


def ig_conversa(ident):
    if not IG_ID_RE.fullmatch(ident or ""):
        raise ValueError("Invalid request.")
    return _ig("conversations/" + quote(ident, safe=""))


def esquecer():
    _itens["v"] = None
    _abert["v"] = None
