# Conversa com o Samply e com a 1CE usando a chave que o próprio usuário conectou em Ajustes.
import hashlib, json, os, re, threading, time
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlsplit
from urllib.request import Request, urlopen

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


def samply_catalogo():
    """Todas as faixas de todos os projetos (para achar a referência de um beat do PC)."""
    from concurrent.futures import ThreadPoolExecutor

    def um(p):
        try:
            return samply_faixas(p["id"], p["nome"])
        except ErroServico:
            return []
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


# ---------- 1CE ----------
def onece(path, body=None, method=None, token=None, raw=False, timeout=60, servico="1CE"):
    if token:
        return _req(ONECE + path, token, body=body, method=method, raw=raw, timeout=timeout, servico=servico)
    return _com_sessao(lambda t: _req(ONECE + path, t, body=body, method=method, raw=raw, timeout=timeout, servico=servico))


def onece_testar(token):
    it = _req(ONECE + "/api/library/files/items", token, servico="1CE")
    return {"beats": len(it.get("beats") or [])}


_itens = {"t": 0, "v": None}
# A 1CE já sabe o que é "som com voz"? Só depois do deploy da fase 1. Antes disso, um trackType 'song'
# seria ignorado e o arquivo viraria beat, então o app só envia músicas quando tem certeza.
_suporte = {"v": None}


def onece_beats(fresco=False):
    if fresco or not _itens["v"] or time.time() - _itens["t"] > 60:
        _itens["v"] = onece("/api/library/files/items").get("beats") or []
        _itens["t"] = time.time()
        if _itens["v"]:
            _suporte["v"] = "track_type" in _itens["v"][0]
    return _itens["v"]


def onece_esquecer():
    _itens["v"] = None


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
