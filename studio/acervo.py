# Lista única da aba Beats: os beats reais do usuário em cada lugar onde estão.
# Fixos: as pastas deste PC e a conta 1CE. Provedores (Samply, Google Drive e outros) entram quando o usuário adiciona.
# O Google Drive entra por pastas (Google Drive para computador) e/ou por arquivos escolhidos pela conta 1CE.
# Um mesmo beat em vários lugares vira uma linha só, com um selo por lugar. Tudo aqui só lê.
import os, time
from urllib.parse import quote

import biblioteca as bib
import contas, gdrive, gdrive_conta, sessao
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


def lista():
    itens, por_chave, por_local, por_onece = [], {}, {}, {}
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

    def junta(chaves, it):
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
    pc = list(bib.beats().values())
    pc.sort(key=lambda b: b["data"], reverse=True)
    for b in pc:
        p = bib.publico(b)
        loc = {"tipo": b.get("nuvem") or "pc", "lugar": b.get("lugar") or b["origem"], "caminho": b["pasta"], "id": b["id"]}
        chaves = [bib.norm(b["nome"]), *[bib.norm(r) for r in b.get("renders") or []]]
        it = acha(chaves[:1])
        if it and it["local"]:
            it["locais"].append(loc)
        else:
            it = {**_novo(b["id"], b["nome"], b["data"]), "bpm": p["bpm"], "tom": p["tom"], "collab": p["collab"],
                  "local": b["id"], "audio": bool(p["audio"]), "stems": p["stems"], "locais": [loc]}
            itens.append(it)
        junta(chaves, it)
        por_local[b["id"]] = it
        for m in p.get("musicas") or []:
            poe_musica(it, bib.sem_ext(m["nome"]), m.get("artista"), "PC", f"/audio?id={b['id']}&r={quote(m['nome'])}")
    na_nuvem = sum(1 for b in pc if b.get("nuvem") == "drive")
    fontes["pc"] = {"n": len(pc) - na_nuvem, "pastas": len(bib.raizes())}
    if gdrive.pastas():
        fontes["drive"] = {"n": na_nuvem, "pastas": len(gdrive.pastas())} if bib.raizes_drive() else \
            {"erro": "Your Google Drive folders are not reachable. Is Google Drive for desktop running and signed in?"}

    # 1b. arquivos do Google Drive escolhidos pela conta 1CE (sem o app do Drive); ZIPs não viram beat
    if sessao.ativa():
        try:
            if gdrive_conta.status()["conectado"]:
                arqs = [a for a in gdrive_conta.arquivos() if a["audio"]]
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
                        it = {**_novo("g-" + a["id"], titulo, _data(a["mod"]), ouvir), "audio": True, "stems": False,
                              "locais": [loc]}
                        itens.append(it)
                    junta(chaves, it)
                fd = fontes.get("drive") or {"n": 0}
                fontes["drive"] = {**fd, "n": (fd.get("n") or 0) + len(arqs), "arquivos": len(arqs)}
        except sv.ErroServico as e:
            fontes["drive"] = {**(fontes.get("drive") or {}), "erro": f"Files picked through 1CE: {e}"}

    # 2. biblioteca da conta 1CE
    if contas.ler("onece"):
        try:
            beats = sv.onece_beats()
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
                junta(chaves, it)
                por_onece.setdefault(str(x["id"]), it)
            fontes["onece"] = {"n": len(beats)}
        except sv.ErroServico as e:
            fontes["onece"] = {"erro": str(e)}
    else:
        fontes["onece"] = {"conectado": False}

    # 3. provedores com chave (hoje: Samply)
    if contas.ler("samply"):
        try:
            import nomes
            ligados = {fid: e.get("local") for fid, e in nomes.estado().items() if e.get("local")}
            faixas = [f for f in sv.samply_catalogo() if "stem" not in (f.get("caminho") or "").lower()]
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
                junta(chaves, it)
            fontes["samply"] = {"n": len(faixas)}
        except sv.ErroServico as e:
            fontes["samply"] = {"erro": str(e)}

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

    itens.sort(key=lambda i: i.get("data") or "", reverse=True)
    return {"beats": itens, "fontes": fontes}
