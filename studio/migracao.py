# Migração para a 1CE a partir de um armazenamento do usuário: "local" (renders das pastas deste PC) ou
# um provedor que ele adicionou (Google Drive, lido como pastas, ou Samply). Monta o plano (o que já está na 1CE, o que falta) e,
# depois que o usuário confirma, sobe cada áudio e cria o beat na biblioteca dele na 1CE, um por vez.
import os, threading, time
from urllib.parse import unquote, urlsplit

import biblioteca as bib
import servicos as sv

FEITOS = os.path.join(bib.DADOS, "migracao.json")
OK_EXT = (".wav", ".mp3")
FONTES = ("local", "drive", "samply")
PASTAS = ("local", "drive")  # fontes lidas como pastas (o Drive pelo Google Drive para computador)
NUVEM = "gd:arquivos"  # "pasta" do Drive que reúne os arquivos escolhidos pela conta 1CE
_lock = threading.Lock()
JOB = {"ativo": False, "parar": False, "total": 0, "feitos": 0, "falhas": 0, "atual": None, "itens": {}, "fim": None, "motivo": None}


def feitos():
    return bib.ler_json(FEITOS, {})


def _chave_feito(fonte, fid):
    # o Samply guarda pelo id da faixa (como antes); o local ganha prefixo para não colidir
    return fid if fonte == "samply" else f"{fonte}:{fid}"


def _indice_1ce():
    idx = {}
    for x in sv.onece_beats(fresco=True):
        for k in (x.get("title"), x.get("audio_name")):
            if k:
                idx.setdefault(bib.norm(k), x)
    return idx


def _dentro(pasta, raiz):
    p, r = os.path.normcase(os.path.normpath(pasta)), os.path.normcase(os.path.normpath(raiz))
    return p == r or p.startswith(r.rstrip("\\/") + os.sep)


def _plano_local(raizes, na1ce, ja):
    """Beats das pastas deste PC que têm render WAV ou MP3."""
    if raizes:
        raizes = [r for r in raizes if r]
    itens, sem = [], 0
    for b in sorted(bib.beats().values(), key=lambda b: b["nome"].lower()):
        if raizes and not any(_dentro(b["pasta"], r) for r in raizes):
            continue
        if not b.get("audio"):
            sem += 1
            continue
        x = None
        for k in [b["nome"], *(b.get("renders") or [])]:
            x = na1ce.get(bib.norm(k))
            if x:
                break
        feito = ja.get(_chave_feito("local", b["id"]))
        if feito:
            st, beat = "feito", feito.get("titulo")
        elif x:
            st, beat = "na1ce", x.get("title")
        else:
            st, beat = "pronto", None
        itens.append({"fonte": "local", "pid": "", "fid": b["id"], "projeto": b.get("origem") or "PC",
                      "nome": os.path.basename(b["audio"]), "titulo": b["nome"], "caminho": b["audio"],
                      "duracao": None, "status": st, "beat": beat})
    return itens, sem


def _plano_nuvem(na1ce, ja):
    """Arquivos de áudio do Google Drive escolhidos pela conta 1CE."""
    import gdrive_conta
    itens = []
    for a in gdrive_conta.arquivos(fresco=True):
        if not a["audio"]:
            continue
        ext = a["ext"]  # do nome ou, sem extensão, do tipo que o Google informa
        titulo = bib.sem_ext(a["nome"])
        x = na1ce.get(bib.norm(titulo))
        fid = "gd:" + a["id"]
        feito = ja.get(_chave_feito("gdrive", fid))  # mesma chave que _rodar grava
        if feito:
            st, beat = "feito", feito.get("titulo")
        elif x:
            st, beat = "na1ce", x.get("title")
        elif ext not in OK_EXT:
            st, beat = "formato", None
        else:
            st, beat = "pronto", None
        itens.append({"fonte": "gdrive", "pid": NUVEM, "fid": fid, "projeto": "Picked files", "nome": a["nome"],
                      "titulo": titulo, "caminho": "Google Drive › " + a["nome"], "duracao": None, "status": st, "beat": beat,
                      "ext": ext})
    return itens


def _plano_samply(pids, na1ce, ja):
    projetos = {p["id"]: p for p in sv.samply_projetos()}
    itens = []
    for pid in pids or []:
        p = projetos.get(pid)
        if not p:
            continue
        for f in sv.samply_faixas(pid, p["nome"], fresco=True):
            ext = os.path.splitext(f["nome"])[1].lower()
            x = na1ce.get(bib.norm(f["titulo"]))
            if f["fid"] in ja:
                st, beat = "feito", ja[f["fid"]].get("titulo")
            elif x:
                st, beat = "na1ce", x.get("title")
            elif ext in bib.AUDIO_TODOS and ext not in OK_EXT:
                st, beat = "formato", None
            else:
                st, beat = "pronto", None
            itens.append({"fonte": "samply", "pid": pid, "fid": f["fid"], "projeto": p["nome"], "nome": f["nome"],
                          "titulo": f["titulo"], "caminho": f["caminho"], "duracao": f["duracao"], "status": st, "beat": beat})
    return itens


def _um_por_nome(itens):
    """Um item por nome de beat: o mesmo beat numa pasta e entre os arquivos escolhidos sobe uma vez só
    (fica o primeiro, a pasta)."""
    vistos, fora = set(), []
    for i in itens:
        k = bib.norm(i["titulo"])
        if k not in vistos:
            vistos.add(k)
            fora.append(i)
    return fora


def plano(fonte, pids=None, juntar=True):
    """fontes "local" e "drive": pids são pastas raiz (vazio = todas). fonte "samply": pids são projetos."""
    if fonte not in FONTES:
        raise ValueError("Unknown storage.")
    na1ce, ja = _indice_1ce(), feitos()
    sem = 0
    if fonte in PASTAS:
        raizes = [p for p in pids or [] if p != NUVEM]
        itens, sem = _plano_local(raizes, na1ce, ja) if raizes or not pids else ([], 0)
        if fonte == "drive" and (not pids or NUVEM in pids):
            import sessao
            if sessao.ativa():
                itens += _plano_nuvem(na1ce, ja)
                if juntar:
                    itens = _um_por_nome(itens)
    else:
        itens = _plano_samply(pids, na1ce, ja)
    resumo = {}
    for i in itens:
        resumo[i["status"]] = resumo.get(i["status"], 0) + 1
    if sem:
        resumo["sem_render"] = sem
    return {"fonte": fonte, "itens": itens, "resumo": resumo}


def iniciar(fonte, escolhidos):
    """escolhidos = [{pid, fid}]; só entra o que o plano atual marca como pronto (evita duplicar)."""
    if fonte not in FONTES:
        raise ValueError("Unknown storage.")
    if fonte not in PASTAS:
        sv.chave(fonte)
    sv.chave("onece")
    with _lock:
        if JOB["ativo"]:
            raise ValueError("A migration is already running.")
    pids = sorted({e["pid"] for e in escolhidos if e.get("pid")})
    quero = {e["fid"] for e in escolhidos}
    # pastas: o plano inteiro, sem juntar nomes, para achar o que a tela mostrou; no Drive, nunca dois beats com o mesmo nome
    fila = [i for i in plano(fonte, pids if fonte not in PASTAS else None, juntar=False)["itens"] if i["fid"] in quero and i["status"] == "pronto"]
    if fonte == "drive":
        fila = _um_por_nome(fila)
    if not fila:
        raise ValueError("Nothing to migrate: what you picked is already on 1CE or is not WAV/MP3.")
    with _lock:
        JOB.update(ativo=True, parar=False, total=len(fila), feitos=0, falhas=0, atual=None, fim=None, motivo=None,
                   itens={i["fid"]: {"titulo": i["titulo"], "projeto": i["projeto"], "st": "fila"} for i in fila})
    threading.Thread(target=_rodar, args=(fila,), daemon=True).start()
    return status()


def _rodar(fila):
    try:
        for i in fila:
            if JOB["parar"]:
                JOB["motivo"] = "Stopped by you."
                break
            JOB["atual"] = i["titulo"]
            fid = i["fid"]
            # troca o registro inteiro em vez de mudar no lugar: a tela pode estar lendo o status ao mesmo tempo
            it = lambda **kw: JOB["itens"].__setitem__(fid, {**JOB["itens"][fid], **kw})
            it(st="baixando")
            try:
                if i["fonte"] == "local":
                    ext, data = _ler_local(i["caminho"])
                elif i["fonte"] == "gdrive":
                    import gdrive_conta
                    ext = i.get("ext") or os.path.splitext(i["nome"])[1].lower()
                    if ext not in OK_EXT:
                        raise sv.ErroServico("1CE only takes WAV or MP3 and this file is another format.", 415)
                    data = gdrive_conta.baixar(i["fid"][3:], sv.LIMITE_AUDIO)
                else:
                    url = sv.samply_link(i["pid"], i["fid"])
                    ext = os.path.splitext(i["nome"])[1].lower()
                    if ext not in OK_EXT:
                        ext = os.path.splitext(unquote(urlsplit(url).path))[1].lower()
                    if ext not in OK_EXT:
                        raise sv.ErroServico("1CE only takes WAV or MP3 and this file is another format.", 415)
                    data = sv.baixar(url, sv.LIMITE_AUDIO)
                it(st="enviando")
                audio_id = sv.onece_enviar("audio", i["titulo"] + ext, data)
                beat = sv.onece_criar_beat(i["titulo"], audio_id)
                reg = {"beat": beat["id"], "titulo": i["titulo"], "projeto": i["projeto"], "ja_existia": bool(beat.get("reused")),
                       "fonte": i["fonte"], "quando": int(time.time())}
                with _lock:
                    d = feitos()
                    d[_chave_feito(i["fonte"], i["fid"])] = reg
                    bib.gravar_json(FEITOS, d)
                it(st="ok", beat=beat["id"], ja_existia=reg["ja_existia"])
                JOB["feitos"] += 1
            except sv.ErroServico as e:
                it(st="erro", erro=str(e)[:240])
                JOB["falhas"] += 1
                if e.code in (401, 403, 429, 503):  # valem para todos os itens: parar em vez de falhar um por um
                    JOB["motivo"] = str(e)
                    break
            except Exception as e:
                it(st="erro", erro=f"Unexpected error: {str(e)[:200]}")
                JOB["falhas"] += 1
    finally:
        JOB.update(ativo=False, atual=None, fim=int(time.time()))


def _ler_local(caminho):
    ext = os.path.splitext(caminho)[1].lower()
    if ext not in OK_EXT:
        raise sv.ErroServico("1CE only takes WAV or MP3 and this render is another format.", 415)
    try:
        if os.path.getsize(caminho) > sv.LIMITE_AUDIO:
            raise sv.ErroServico(f"The render is over {sv.LIMITE_AUDIO // sv.MB} MB, the 1CE limit.", 413)
        with open(caminho, "rb") as f:
            return ext, f.read()
    except OSError:
        raise sv.ErroServico("The render is no longer on this PC. Was it moved or renamed?", 404)


def status():
    return {k: v for k, v in JOB.items() if k != "parar"} | {"parando": JOB["parar"] and JOB["ativo"]}


def parar():
    JOB["parar"] = True
    return status()
