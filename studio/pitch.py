# Pitch: o CRM de DMs do Instagram. Guarda só neste PC (dados/pitch.json) as pessoas com quem você já conversa
# por DM e os links privados da 1CE que mandou para cada uma.
# Versão manual: o app cria o link na 1CE, copia a mensagem e abre a conversa; você cola e envia no Instagram.
# A API da Meta (caixa de entrada e envio pelo app) entra depois sem mudar estes dados: "canal" no envio,
# "igsid" no contato e "meta" no topo já existem para isso (docs/pitch.md).
import hashlib, json, os, re, threading, time, uuid
from datetime import datetime
from urllib.parse import quote, urlsplit

import biblioteca as bib
import guarda
import servicos as sv
import sessao

ARQ = os.path.join(bib.DADOS, "pitch.json")
VERSAO = 1
_lock = threading.Lock()

ETAPAS = ("new", "sent", "replied", "interested", "placed", "passed")
TIPOS = ("artist", "producer")
KINDS = ("beat", "pack")
ACOES = ("enviado", "desfazer", "descartar")
ACOES_LOOP = ("mandado", "desfazer")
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
# os beats de um pack, para saber se um loop já foi mandado dentro dele
ROTA_PACK = "/api/library/files/pack-tracks/"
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
    try:
        d = guarda.ler(ARQ, _vazio(), lambda d: isinstance(d.get("contatos"), list) and isinstance(d.get("envios"), list))
    except OSError:
        raise sv.ErroServico("Another program is using your Pitch list (dados/pitch.json). Nothing was changed. Try again.", 500)
    m = d.get("modelos") if isinstance(d.get("modelos"), dict) else {}
    d["modelos"] = {k: m[k] if isinstance(m.get(k), str) else v for k, v in MODELOS.items()}
    if not isinstance(d.get("meta"), dict):
        d["meta"] = {"conectado": False}
    return d


def _gravar(d):
    guarda.gravar(ARQ, d)


def publico(d=None):
    d = d or _ler()
    envios = sorted((e for e in d["envios"] if e.get("status") != "discarded"), key=lambda e: e.get("criado") or 0, reverse=True)
    return {"contatos": _com_mandado(d), "envios": envios, "modelos": d["modelos"], "meta": d["meta"],
            "etapas": list(ETAPAS), "tipos": list(TIPOS)}


def estado():
    with _lock:
        d = _ler()
        r = publico(d)
    _ver_packs(d)  # em segundo plano: a lista abre com o que já se sabe dos packs
    return r


# ---------- o que já foi mandado para o dono do loop (T246) ----------
# Um loop conta como mandado quando o beat foi mandado sozinho, dentro de um pack ou quando a pessoa marcou à mão.
# O conteúdo de cada pack vem da 1CE e fica neste PC: sem internet ou sem resposta, vale o último que se leu.
ARQ_PACKS = os.path.join(bib.DADOS, "pitch-packs.json")
VALE_PACK = 300  # antes disto não lê o mesmo pack de novo
PAUSA_PACKS = 60  # depois de um erro da 1CE
ESPERA_PACKS = 2  # o máximo que uma mudança feita na tela espera por um pack que ainda não foi lido
_packs_lock = threading.Lock()  # quem tem este nunca pega o _lock
_packs = {"v": None, "t": {}, "fila": [], "th": None, "depois": 0}


def _conteudo_packs():
    """{pack: [beats]}: o último conteúdo conhecido. Chamar com _packs_lock."""
    if _packs["v"] is None:
        d = bib.ler_json(ARQ_PACKS, None)
        d = d.get("packs") if isinstance(d, dict) else None
        _packs["v"] = {k: [str(b) for b in v] for k, v in d.items() if UUID_RE.match(k) and isinstance(v, list)} \
            if isinstance(d, dict) else {}
    return _packs["v"]


def _mandados(d):
    """(contato, beat) já mandados sozinhos e os packs já mandados a cada contato."""
    beats, packs = set(), {}
    for e in d["envios"]:
        if e.get("status") == "sent" and e.get("item"):
            cid, item = e.get("contato"), str(e["item"]).lower()
            if e.get("kind") == "pack":
                packs.setdefault(cid, set()).add(item)
            else:
                beats.add((cid, item))
    return beats, packs


def _com_mandado(d):
    """Os contatos como a tela vê, com "mandado" e "mandado_por" em cada loop. São cópias: nada disto é gravado."""
    beats, packs = _mandados(d)
    with _packs_lock:
        dentro = {cid: {b for p in ps for b in _conteudo_packs().get(p, ())} for cid, ps in packs.items()}
    out = []
    for c in d["contatos"]:
        loops = []
        for x in c.get("loops") or []:
            item = str(x.get("item") or "").lower()
            por = "beat" if (c["id"], item) in beats else "pack" if item in dentro.get(c["id"], ()) \
                else "marcado" if x.get("marcado") else None
            loops.append({**{k: v for k, v in x.items() if k != "marcado"}, "mandado": por is not None, "mandado_por": por})
        out.append({**c, "loops": loops})
    return out


def _ver_packs(d):
    """Lê na 1CE, em segundo plano, os packs já mandados a quem ainda tem loop pendente.
    Devolve a leitura em andamento, ou None quando não há nada para ler agora."""
    packs, agora = _mandados(d)[1], time.time()
    pendentes = {p for c in _com_mandado(d) if c["id"] in packs and not c.get("arquivado")
                 and any(not x["mandado"] for x in c["loops"]) for p in packs[c["id"]] if UUID_RE.match(p)}
    with _packs_lock:
        if agora < _packs["depois"]:
            return None
        faltam = [p for p in pendentes if agora - _packs["t"].get(p, 0) > VALE_PACK]
        _packs["fila"] += [p for p in faltam if p not in _packs["fila"]]
        if not faltam:
            return None
        if _packs["th"] is None:
            _packs["th"] = threading.Thread(target=_ler_packs, daemon=True)
            _packs["th"].start()
        return _packs["th"]


def _ler_packs():
    while True:
        with _packs_lock:
            if not _packs["fila"]:
                _packs["th"] = None
                return
            p = _packs["fila"][0]
        beats, parar = None, False
        try:
            r = sv.onece(ROTA_PACK + p, timeout=15)
            if isinstance(r, dict) and isinstance(r.get("beats"), list):
                beats = [i for i in (str(b.get("id") or "").lower() for b in r["beats"] if isinstance(b, dict)) if UUID_RE.match(i)]
        except sv.ErroServico as e:
            parar = e.code != 404  # um pack apagado ou de outra conta não impede os outros
        except Exception:
            parar = True
        with _packs_lock:
            v = _conteudo_packs()
            _packs["t"][p] = time.time()
            if beats is not None and v.get(p) != beats:
                v[p] = beats
                try:
                    bib.gravar_json(ARQ_PACKS, {"v": 1, "packs": v})
                except OSError:
                    pass  # vale na memória; grava na próxima mudança
            _packs["fila"] = [] if parar else [x for x in _packs["fila"] if x != p]
            if parar:
                _packs["t"].pop(p, None)
                _packs["depois"] = time.time() + PAUSA_PACKS


def _com_packs(d):
    """A resposta a uma mudança feita na tela: espera um pouco por um pack que ainda não foi lido. Chamar sem o _lock."""
    th = _ver_packs(d)
    if th:
        th.join(ESPERA_PACKS)
    with _lock:
        return publico()


def aquecer():
    """Ao ligar o Studio: lê os packs antes de a pessoa abrir o Pitch."""
    try:
        with _lock:
            d = _ler()
        _ver_packs(d)
    except Exception:
        pass  # o Pitch tenta de novo (e mostra o erro, se for o caso) quando abrir


def marcar_loop(body):
    """mandado: a pessoa diz que o dono do loop já recebeu este beat por outro caminho. desfazer: tira essa marca.
    Só a marca muda: não cria link, não abre o Instagram e não muda a etapa nem o histórico de envios."""
    acao, item = body.get("acao"), str(body.get("item") or "").lower()
    if acao not in ACOES_LOOP:
        raise ValueError("Invalid request.")
    with _lock:
        d = _ler()
        c = _contato(d, body.get("contato"), ativo=True)
        x = next((x for x in c.get("loops") or [] if str(x.get("item") or "").lower() == item), None)
        if not x:
            raise sv.ErroServico(f"This beat is not in the list of @{c['ig']} anymore.", 404)
        if acao == "mandado":
            x["marcado"] = int(time.time())
        else:
            x.pop("marcado", None)
        _gravar(d)
        return publico(d)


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


def _loops(v, antes=()):
    """A lista nova de loops. A marca "já mandei" vem só do que estava salvo (antes), nunca do pedido."""
    if not isinstance(v, list):
        raise ValueError("Invalid request.")
    marcas = {str(x.get("item") or "").lower(): x["marcado"] for x in antes if x.get("marcado")}
    out, vistos = [], set()
    for x in v:
        if not isinstance(x, dict):
            raise ValueError("Invalid request.")
        item = str(x.get("item") or "").lower()
        if not UUID_RE.match(item):
            raise ValueError("Choose the beats from your 1CE library.")
        if item not in vistos:
            vistos.add(item)
            out.append({"item": item, "titulo": _linha(x.get("titulo"), 200, "Title") or "Untitled",
                        **({"marcado": marcas[item]} if item in marcas else {})})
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
            c["loops"] = _loops(body["loops"], c.get("loops") or ())
        c["atualizado"] = agora
        _gravar(d)
    r = _com_packs(d) if "loops" in body else publico(d)
    return {"contato": next((x for x in r["contatos"] if x["id"] == c["id"]), None), **r}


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


def _destinatario(c):
    """O nome que a 1CE guarda no link, para o dono saber de quem são as aberturas."""
    return str(c.get("nome") or "").strip()[:80].strip() or "@" + c["ig"]


def _novo_link(kind, item, para=None, token=None):
    """token: um token que o app já guardou. Repetir o pedido com ele devolve o mesmo link, nunca um segundo."""
    corpo = {**({"recipient": para} if para else {}), **({"token": token} if token else {})}
    r = sv.onece(ROTA_LINK.format(kind=kind, item=item), body=corpo, method="POST")
    r = r if isinstance(r, dict) else {}
    token = r.get("token")
    if not token and isinstance(r.get("url"), str):
        m = re.fullmatch(r"/shared/([A-Za-z0-9_-]{43})", urlsplit(r["url"]).path)
        token = m.group(1) if m else None
    if not isinstance(token, str) or not TOKEN_RE.match(token):
        raise sv.ErroServico("1CE did not return a valid link. Nothing was sent.", 502)
    # o endereço é sempre o site da 1CE deste app, nunca um que veio na resposta
    return f"{sessao.WEB}/shared/{token}"


def criar_link(body, token=None):
    """O link privado da 1CE para um contato e um beat/pack. Um rascunho do mesmo par reaproveita o link.
    token: o app nativo guarda o token antes de pedir; um registro que já usa esse link também é reaproveitado."""
    cid, kind, item = str(body.get("contato") or ""), str(body.get("kind") or ""), str(body.get("item") or "").lower()
    if kind not in KINDS:
        raise ValueError("Choose a beat or a pack.")
    if not UUID_RE.match(item):
        raise ValueError("Choose a beat or pack from your 1CE library.")
    titulo = _linha(body.get("titulo"), 200, "Title") or "Untitled"
    def existente(d):
        dono = next((e for e in d["envios"] if token and str(e.get("url") or "").endswith("/shared/" + token)
                     and (e.get("contato"), e.get("kind"), e.get("item")) == (cid, kind, item)), None)
        return dono or _rascunho(d, cid, kind, item)
    with _lock:
        d = _ler()
        c = _contato(d, cid, ativo=True)
        e = existente(d)
        if e:
            return {"envio": e, "novo": False, **publico(d)}
    url = _novo_link(kind, item, _destinatario(c), token)  # fora do lock: a 1CE pode demorar
    with _lock:
        d = _ler()
        _contato(d, cid, ativo=True)
        e = existente(d)
        if not e:
            if len(d["envios"]) >= MAX_ENVIOS:
                raise ValueError("Your send history is full.")
            e = {"id": uuid.uuid4().hex[:12], "contato": cid, "kind": kind, "item": item, "titulo": titulo, "url": url,
                 "mensagem": "", "status": "draft", "canal": "manual", "criado": int(time.time()), "aberto": None,
                 "enviado": None, "etapa_antes": None}
            d["envios"].append(e)
            _gravar(d)
        return {"envio": e, "novo": True, **publico(d)}


def contato_do_app(cid):
    """Para o app nativo: o contato existe e está ativo? Devolve como ele aparece na tela."""
    with _lock:
        try:
            c = _contato(_ler(), cid, ativo=True)
        except ValueError as e:
            raise sv.ErroServico(str(e), 409, codigo="contact") from None
        except sv.ErroServico as e:
            raise sv.ErroServico(str(e), e.code, codigo="contact" if e.code == 404 else e.codigo) from None
        return {"id": c["id"], "nome": c.get("nome") or "", "ig": c["ig"]}


def link_do_app(body):
    """O passo Pitch do envio FL Studio -> 1CE: link + rascunho. Não abre o Instagram e não marca nada como enviado."""
    token = body.get("token")
    if not isinstance(token, str) or not TOKEN_RE.fullmatch(token):
        raise ValueError("Invalid request.")
    contato_do_app(body.get("contato"))
    e = criar_link(body, token)["envio"]
    return {"id": e["id"], "url": e["url"]}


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
    return _com_packs(d) if acao == "enviado" and e.get("kind") == "pack" else publico(d)


# ---------- biblioteca da 1CE ----------
# As mesmas regras do site (cover-templates-v2.ts): sem imagem enviada, a capa é um modelo pintado de uma cor.
CORES_CAPA = ("plum", "navy", "petrol", "moss", "olive", "caramel", "brick", "wine", "slate", "graphite")
CAPA_PADRAO = {"beat": "boss-cd-fosco", "pack": "boss-pack-sai-gira"}
# modelos que a 1CE juntou com a versão animada
CAPA_JUNTA = {"boss-cd-cristal": "boss-cd-cristal-giro", "boss-cd-impresso": "boss-cd-impresso-giro",
              "boss-cd-vinil-gravado": "boss-cd-vinil-giro", "boss-pack-acrilico": "boss-pack-acrilico-brilho",
              "boss-pack-mecanico": "boss-pack-mecanico-giro", "boss-pack-fosco": "boss-pack-sai-gira"}
CAPA_RE = {"beat": re.compile(r"(?:boss|edu)-cd-[a-z0-9-]{1,40}"), "pack": re.compile(r"(?:boss|edu)-pack-[a-z0-9-]{1,40}")}
MAX_CAPA = 16 * 1024 * 1024


def _cor_auto(semente):
    h = 0x811C9DC5
    for ch in semente:
        h = ((h ^ ord(ch)) * 0x01000193) & 0xFFFFFFFF
    return CORES_CAPA[h % len(CORES_CAPA)]


def _capa(kind, x):
    """O endereço da capa: a imagem enviada (pelo Studio, com o login) ou o desenho público do modelo na 1CE."""
    f = str(x.get("cover_file_id") or "")
    if re.fullmatch(r"[0-9]{1,18}", f):
        return "/api/pitch/capa?f=" + f
    st = x.get("cover_style") if isinstance(x.get("cover_style"), dict) else {}
    t = CAPA_JUNTA.get(str(st.get("template")), str(st.get("template") or ""))
    if not CAPA_RE[kind].fullmatch(t):
        t = CAPA_PADRAO[kind]
    cor = st.get("color")
    if cor not in CORES_CAPA:
        # um CD no automático é sempre plum; um pack tem a sua cor, tirada do id dele e do dono
        cor = "plum" if kind == "beat" else _cor_auto(f"{x['id']}:{x.get('owner_id') or 0}")
    return f"{sessao.WEB}/share-cards/{t}-{cor}.jpg?v=1"


def _tipo_imagem(b):
    if b[:3] == b"\xff\xd8\xff":
        return "image/jpeg"
    if b[:8] == b"\x89PNG\r\n\x1a\n":
        return "image/png"
    if b[:4] == b"RIFF" and b[8:12] == b"WEBP":
        return "image/webp"
    return None


def capa(f):
    """(bytes, tipo) de uma capa enviada para a 1CE."""
    if not re.fullmatch(r"[0-9]{1,18}", f or ""):
        raise ValueError("Invalid request.")
    with sv.onece_stream("/api/library/files/cover/" + f) as r:
        b = r.read(MAX_CAPA + 1)
    tipo = _tipo_imagem(b)
    if not tipo or len(b) > MAX_CAPA:
        raise sv.ErroServico("1CE could not open this cover.", 502)
    return b, tipo


def itens(fresco=False):
    """Beats e packs da biblioteca da 1CE para escolher o que mandar (só o que a tela precisa)."""
    if fresco or not _itens["v"] or time.time() - _itens["t"] > 60:
        r = sv.onece("/api/library/files/items")
        r = r if isinstance(r, dict) else {}
        beats = [{"id": str(b["id"]).lower(), "title": str(b.get("title") or "Untitled")[:200],
                  "created_at": str(b.get("created_at") or ""), "song": b.get("track_type") == "song",
                  "artist": str(b.get("artist_name") or "")[:80], "capa": _capa("beat", b)}
                 for b in r.get("beats") or [] if isinstance(b, dict) and UUID_RE.match(str(b.get("id") or "").lower())]
        packs = [{"id": str(p["id"]).lower(), "title": str(p.get("title") or "Untitled")[:200],
                  "created_at": str(p.get("created_at") or ""), "tracks": int(p.get("track_count") or 0),
                  "capa": _capa("pack", p)}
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


def ig_conversas(after="", com_fotos=True):
    if after and not IG_CURSOR_RE.fullmatch(after):
        raise ValueError("Invalid request.")
    r = _ig("conversations" + ("?after=" + quote(after, safe="") if after else ""))
    if com_fotos:  # a importação passa por todo mundo: lá só interessa a foto de quem vira contato
        _pedir_fotos([c["participant"] for c in r.get("conversations") or []
                      if isinstance(c, dict) and isinstance(c.get("participant"), dict)], "username", "id")
    return r


def ig_conversa(ident):
    if not IG_ID_RE.fullmatch(ident or ""):
        raise ValueError("Invalid request.")
    return _ig("conversations/" + quote(ident, safe=""))


# ---------- importar do Inbox quem já recebeu link da 1CE (T193) ----------
# Lê as conversas uma a uma, em segundo plano, e guarda só o @, a data e o link: nunca o texto das mensagens.
# A Meta só mostra as 20 mensagens mais novas de cada conversa: um link mais antigo que isso não aparece.
ARQ_IMP = os.path.join(bib.DADOS, "pitch-inbox.json")
LINK_1CE_RE = re.compile(r"(?<![\w.@/-])(?:https?://)?(?:www\.)?1ce\.lol/(shared/[A-Za-z0-9_-]{43}(?![A-Za-z0-9_-])|u/[A-Za-z0-9._-]{1,64})", re.I)
PAUSA_IMP = 1.5  # a 1CE aceita 60 leituras por minuto; sobra espaço para a pessoa usar o Inbox
ESPERA_IMP = 60  # quando a 1CE ou a Meta pedem pausa
INTERVALO_IMP = 600  # abrir a aba de novo antes disto não relê nada
_imp_lock = threading.Lock()
_ritmo = threading.Lock()
_imp_ult = [0.0]  # quando começou a última leitura
_imp = {"st": "parado", "lidas": 0, "links": 0, "novos": 0, "fim": 0, "erro": None, "codigo": None}


def _ts(iso):
    try:
        return int(datetime.fromisoformat(str(iso).replace("Z", "+00:00")).timestamp())
    except ValueError:
        return 0


def _links_da_conversa(c):
    """[(url, quando)] dos links da 1CE que o dono mandou, do mais antigo ao mais novo, e se a pessoa escreveu depois."""
    out, respondeu = {}, False
    for m in c.get("messages") or []:
        if not isinstance(m, dict):
            continue
        if m.get("mine") is not True:
            respondeu = bool(out)
            continue
        for x in LINK_1CE_RE.finditer(str(m.get("text") or "")):
            caminho = x.group(1)
            tipo, resto = caminho.split("/", 1)
            url = f"{sessao.WEB}/{tipo.lower()}/{resto.rstrip('.')}"
            out.setdefault(url, _ts(m.get("at")))
            respondeu = False
    return list(out.items()), respondeu


def _itens_dos_links(urls):
    """O beat ou pack de cada link privado, quando a 1CE sabe dizer (só links desta conta)."""
    tokens = [m.group(1) for m in map(TOKEN_URL_RE.search, urls) if m]
    if not tokens:
        return {}
    try:
        r = sv.onece(ROTA_ABERTURAS, body={"tokens": tokens}, method="POST", timeout=30)
    except sv.ErroServico:
        return {}  # sem o título o contato entra do mesmo jeito
    out = {}
    for x in (r.get("links") if isinstance(r, dict) else None) or []:
        i = x.get("item") if isinstance(x, dict) else None
        if isinstance(i, dict) and i.get("kind") in KINDS and UUID_RE.match(str(i.get("id") or "").lower()):
            out[f"{sessao.WEB}/shared/{x.get('token')}"] = {
                "kind": i["kind"], "item": str(i["id"]).lower(), "titulo": str(i.get("title") or "Untitled")[:200]}
    return out


def _importar_pessoa(ig, igsid, links, respondeu):
    """Cria o contato (ou completa o que já existe) e registra os links que faltam. Devolve 1 se o contato é novo.
    Quem está arquivado continua arquivado; nome, tipo, nota e etapa escolhidos pela pessoa não mudam."""
    with _lock:
        d = _ler()
        c = next((x for x in d["contatos"] if igsid and x.get("igsid") == igsid), None) \
            or next((x for x in d["contatos"] if x.get("ig") == ig), None)
        if c and c.get("arquivado"):
            return 0
        tem = {e.get("url"): e for e in d["envios"] if c and e.get("contato") == c["id"]}
        faltam = [(u, t) for u, t in links if u not in tem]
    info = _itens_dos_links([u for u, _ in faltam]) if faltam else {}  # fora do lock: a 1CE pode demorar
    agora = int(time.time())
    with _lock:
        d = _ler()
        c = next((x for x in d["contatos"] if igsid and x.get("igsid") == igsid), None) \
            or next((x for x in d["contatos"] if x.get("ig") == ig), None)
        if c and c.get("arquivado"):
            return 0
        ultimo = max(t for _, t in links) or agora
        novo = c is None
        mudou = novo
        if novo:
            if len(d["contatos"]) >= MAX_CONTATOS:
                raise sv.ErroServico(f"Your list is full ({MAX_CONTATOS} contacts).", 409, "pitch_list_full")
            c = {"id": uuid.uuid4().hex[:12], "ig": ig, "nome": "", "tipo": "artist",
                 "etapa": "replied" if respondeu else "sent", "nota": "", "loops": [], "criado": agora,
                 "conversa": min(t for _, t in links) or agora, "arquivado": None, "igsid": igsid,
                 "origem": "inbox", "atualizado": ultimo}
            d["contatos"].append(c)
        elif igsid and not c.get("igsid"):
            c["igsid"] = igsid
            mudou = True
        tem = {e.get("url"): e for e in d["envios"] if e.get("contato") == c["id"]}
        for url, t in links:
            e = tem.get(url)
            if e:
                # o rascunho feito aqui apareceu na conversa: foi mandado (só uma vez, para respeitar um "Undo")
                if e.get("status") != "draft" or e.get("visto_ig"):
                    continue
                e.update(status="sent", enviado=t or agora, visto_ig=True)
            else:
                if len(d["envios"]) >= MAX_ENVIOS:
                    break
                e = {"id": uuid.uuid4().hex[:12], "contato": c["id"], "kind": "beat", "item": None,
                     "titulo": "1CE profile" if "/u/" in url else "1CE link", **info.get(url, {}), "url": url,
                     "mensagem": "", "status": "sent", "canal": "inbox", "criado": t or agora, "aberto": None,
                     "enviado": t or agora, "etapa_antes": None, "visto_ig": True}
                d["envios"].append(e)
            mudou = True
            if c.get("etapa") == "new":
                e["etapa_antes"], c["etapa"] = "new", "sent"
                c["atualizado"] = agora
        if mudou:
            _gravar(d)
        return int(novo)


def _ler_imp():
    try:
        with open(ARQ_IMP, encoding="utf-8") as f:
            d = json.load(f)
        if isinstance(d, dict) and isinstance(d.get("lidas"), dict):
            return d
    except (OSError, ValueError):
        pass
    return {"v": 1, "conta": None, "completo": False, "lidas": {}}


def _com_pausa(fn, *a):
    """Uma leitura no ritmo permitido; espera quando pedem pausa e tenta de novo uma falha passageira."""
    pausas = falhas = 0
    while True:
        with _ritmo:  # a importação e as fotos dividem o mesmo ritmo
            time.sleep(max(0, _imp_ult[0] + PAUSA_IMP - time.monotonic()))
            _imp_ult[0] = time.monotonic()
        try:
            return fn(*a)
        except sv.ErroServico as e:
            if e.codigo == "instagram_rate_limited" and pausas < 5:
                pausas += 1
                time.sleep(ESPERA_IMP)
            elif e.codigo == "instagram_unavailable" and falhas < 2:
                falhas += 1
            else:
                raise


def _varrer():
    memo, after = _ler_imp(), ""
    while True:
        pag = _com_pausa(ig_conversas, after, False)
        conta = str(pag.get("username") or "").lower()
        if memo.get("conta") != conta:  # outra conta do Instagram: começa do zero
            memo = {"v": 1, "conta": conta, "completo": False, "lidas": {}}
        mudaram = 0
        for c in pag.get("conversations") or []:
            p = c.get("participant") if isinstance(c.get("participant"), dict) else {}
            ig, ident = str(p.get("username") or "").lower(), str(c.get("id") or "")
            if not IG_RE.fullmatch(ig) or not IG_ID_RE.fullmatch(ident):
                continue
            chave, versao = hashlib.sha256(ident.encode()).hexdigest()[:16], str(c.get("updatedAt") or "")
            if versao and memo["lidas"].get(chave) == versao:
                continue
            mudaram += 1
            try:
                links, respondeu = _links_da_conversa(_com_pausa(ig_conversa, ident))
            except sv.ErroServico as e:
                if e.codigo not in ("instagram_conversation_not_found", "instagram_unavailable"):
                    raise
                continue  # esta fica para a próxima vez
            if links:
                novo = _importar_pessoa(ig, str(p.get("id") or "") or None, links, respondeu)
                _imp["novos"] += novo
                _imp["links"] += 1
            memo["lidas"][chave] = versao
            _imp["lidas"] += 1
        after = pag.get("next") or ""
        if not after:
            memo["completo"] = True
        bib.gravar_json(ARQ_IMP, memo)
        # as conversas vêm da mais nova para a mais antiga: página sem novidade encerra, se tudo já foi lido um dia
        if not after or (memo["completo"] and not mudaram):
            return


def _importar():
    try:
        _varrer()
        with _lock:
            d = _ler()
        th = _ver_packs(d)
        if th:
            th.join(30)  # a tela recarrega a lista quando esta leitura acaba: os packs já entram nela
        _imp.update(st="ok", erro=None, codigo=None)
    except sv.ErroServico as e:
        _imp.update(st="erro", erro=str(e), codigo=e.codigo)
    except Exception:
        _imp.update(st="erro", erro="Could not finish reading your Inbox. Try again.", codigo=None)
    finally:
        _imp["fim"] = int(time.time())


def importar_estado():
    return dict(_imp)


def importar(body):
    """Começa a leitura em segundo plano. Sem "agora", não repete se terminou bem há menos de 10 minutos."""
    if not sessao.ativa():
        raise sv.ErroServico("Sign in to 1CE in Settings to import from your Inbox.", 409, "sign_in_required")
    with _imp_lock:
        recente = _imp["st"] == "ok" and time.time() - _imp["fim"] < INTERVALO_IMP
        if _imp["st"] != "lendo" and (body.get("agora") is True or not recente):
            _imp.update(st="lendo", lidas=0, links=0, novos=0, erro=None, codigo=None)
            threading.Thread(target=_importar, daemon=True).start()
    return importar_estado()


# ---------- fotos de perfil (T194) ----------
# A Meta só mostra a foto de quem já escreveu para a conta, por um link que vence em dias: a imagem fica neste PC.
DIR_FOTOS = os.path.join(bib.DADOS, "pitch-fotos")
ARQ_FOTOS = os.path.join(DIR_FOTOS, "fotos.json")
IGSID_RE = re.compile(r"[0-9]{1,32}")
FOTO_URL_RE = re.compile(r"https://[a-z0-9.-]+\.(?:cdninstagram\.com|fbcdn\.net|fbsbx\.com)/", re.I)
FOTO_VALE = 7 * 86400  # depois disto busca de novo (a pessoa pode ter trocado a foto ou respondido)
FOTO_ESPERA = 600  # depois de um erro da 1CE ou da Meta
MAX_FOTO = 3 * 1024 * 1024
_fotos_lock = threading.Lock()
_fotos = {"v": None, "fila": {}, "rodando": False, "depois": 0}


def _ler_fotos():
    """{@: {"id", "t", "tem"}}. Chamar com _fotos_lock."""
    if _fotos["v"] is None:
        try:
            with open(ARQ_FOTOS, encoding="utf-8") as f:
                d = json.load(f)
        except (OSError, ValueError):
            d = None
        _fotos["v"] = {k: x for k, x in d.items() if IG_RE.fullmatch(k) and isinstance(x, dict)
                       and IGSID_RE.fullmatch(str(x.get("id"))) and isinstance(x.get("t"), int)} if isinstance(d, dict) else {}
    return _fotos["v"]


def _pedir_fotos(pessoas, campo_ig="ig", campo_id="igsid"):
    """Põe na fila quem ainda não tem foto (ou tem uma antiga) e busca em segundo plano."""
    agora = int(time.time())
    with _fotos_lock:
        if agora < _fotos["depois"] or not sessao.ativa():
            return
        v = _ler_fotos()
        for p in pessoas:
            ig, ident = str(p.get(campo_ig) or "").lower(), str(p.get(campo_id) or "")
            if IG_RE.fullmatch(ig) and IGSID_RE.fullmatch(ident) and agora - v.get(ig, {}).get("t", 0) > FOTO_VALE:
                _fotos["fila"].setdefault(ig, ident)
        if _fotos["fila"] and not _fotos["rodando"]:
            _fotos["rodando"] = True
            threading.Thread(target=_buscar_fotos, daemon=True).start()


def _baixar_foto(url):
    if not FOTO_URL_RE.match(url):
        return None
    try:
        b = sv.baixar(url, MAX_FOTO)
    except (OSError, ValueError, sv.ErroServico):
        return None
    return b if _tipo_imagem(b) else None


def _buscar_fotos():
    falhas = 0
    while True:
        with _fotos_lock:
            if not _fotos["fila"]:
                _fotos["rodando"] = False
                return
            ig, ident = next(iter(_fotos["fila"].items()))
        try:
            try:
                url = str(_com_pausa(_ig, "people/" + ident).get("photo") or "")
                falhas = 0
            except sv.ErroServico as e:
                falhas += 1
                if e.codigo != "instagram_unavailable" or falhas > 2:
                    raise
                url = "falhou"  # só esta pessoa: segue para a próxima
            b = _baixar_foto(url) if url else None
            with _fotos_lock:
                v = _ler_fotos()
                if b:
                    os.makedirs(DIR_FOTOS, exist_ok=True)
                    tmp = os.path.join(DIR_FOTOS, ident + ".tmp")
                    with open(tmp, "wb") as f:
                        f.write(b)
                    os.replace(tmp, os.path.join(DIR_FOTOS, ident + ".img"))
                antes = v.get(ig, {})
                # sem foto nova, a que já estava aqui continua; um download que falhou tenta de novo no dia seguinte
                t = int(time.time()) - (FOTO_VALE - 86400 if url and not b else 0)
                v[ig] = {"id": ident, "t": t, "tem": bool(b) or (antes.get("tem") is True and antes.get("id") == ident)}
                os.makedirs(DIR_FOTOS, exist_ok=True)
                bib.gravar_json(ARQ_FOTOS, v)
                _fotos["fila"].pop(ig, None)
        except Exception:  # 1CE sem a rota, sem conexão ou sem permissão: ficam as letras e tenta mais tarde
            with _fotos_lock:
                _fotos.update(fila={}, rodando=False, depois=int(time.time()) + FOTO_ESPERA)
            return


def fotos():
    """As fotos que já estão neste PC, por @, e quantas faltam. Abrir a aba começa a busca do que falta."""
    with _lock:
        d = _ler()
    _pedir_fotos([c for c in d["contatos"] if not c.get("arquivado")])
    with _fotos_lock:
        return {"faltam": len(_fotos["fila"]),
                "fotos": {ig: f"/api/pitch/foto?p={x['id']}&v={x['t']}" for ig, x in _ler_fotos().items() if x.get("tem") is True}}


def foto(p):
    if not IGSID_RE.fullmatch(p or ""):
        raise ValueError("Invalid request.")
    try:
        with open(os.path.join(DIR_FOTOS, p + ".img"), "rb") as f:
            b = f.read()
    except OSError:
        raise sv.ErroServico("No photo for this person.", 404)
    return b, _tipo_imagem(b) or "application/octet-stream"


def esquecer():
    _itens["v"] = None
    _abert["v"] = None
    with _packs_lock:  # outra conta ou outra chave: tenta ler de novo; o que já se sabe dos packs continua
        _packs.update(t={}, depois=0)
