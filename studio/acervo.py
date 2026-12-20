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


def lista():
    itens, por_chave, por_local = [], {}, {}
    fontes = {}

    def junta(chaves, it):
        for k in chaves:
            if k and k not in por_chave:
                por_chave[k] = it

    def acha(chaves):
        return next((por_chave[k] for k in chaves if k and k in por_chave), None)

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
                it = acha(chaves)
                if it and not any(l["tipo"] == "onece" for l in it["locais"]):
                    it["locais"].append(loc)
                    it.setdefault("ouvir_remoto", ouvir)
                elif not it:
                    it = {**_novo("o-" + str(x["id"]), titulo, _data(x.get("created_at")), ouvir), "audio": bool(ouvir),
                          "stems": bool(x.get("stems_file_id")), "locais": [loc]}
                    itens.append(it)
                junta(chaves, it)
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

    itens.sort(key=lambda i: i.get("data") or "", reverse=True)
    return {"beats": itens, "fontes": fontes}
