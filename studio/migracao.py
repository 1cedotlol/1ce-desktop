# Migração para a 1CE a partir de um armazenamento do usuário: "local" (renders das pastas deste PC) ou
# um provedor que ele adicionou (Google Drive, lido como pastas, ou Samply). Monta o plano (o que já está na 1CE, o que falta) e,
# depois que o usuário confirma, sobe cada áudio e cria o beat na biblioteca dele na 1CE, um por vez.
import os, threading, time
from urllib.parse import unquote, urlsplit

import biblioteca as bib
import guarda
import servicos as sv

FEITOS = os.path.join(bib.DADOS, "migracao.json")
OK_EXT = (".wav", ".mp3")
FONTES = ("local", "drive", "samply")
PASTAS = ("local", "drive")  # fontes lidas como pastas (o Drive pelo Google Drive para computador)
NUVEM = "gd:arquivos"  # "pasta" do Drive que reúne os arquivos escolhidos pela conta 1CE
_lock = threading.Lock()
JOB = {"ativo": False, "parar": False, "total": 0, "feitos": 0, "falhas": 0, "atual": None, "itens": {}, "fim": None, "motivo": None}


def feitos():
    return guarda.ler(FEITOS, {})


def _chave_feito(fonte, fid):
    # o Samply guarda pelo id da faixa (como antes); o local ganha prefixo para não colidir
    return fid if fonte == "samply" else f"{fonte}:{fid}"


def _indice_1ce():
    """Dois índices por nome: beats e músicas com voz. Um beat nunca conta como "já na 1CE" por causa de uma música."""
    import musica
    itens = sv.onece_beats(fresco=True)
    return {"beat": musica.indice_1ce(itens, "beat"), "song": musica.indice_1ce(itens, "song")}


def _dentro(pasta, raiz):
    p, r = os.path.normcase(os.path.normpath(pasta)), os.path.normcase(os.path.normpath(raiz))
    return p == r or p.startswith(r.rstrip("\\/") + os.sep)


def _status(feito, x, suporte=True, formato_ok=True, tipo="beat"):
    if feito:
        return "feito", feito.get("titulo")
    if x:
        return "na1ce", x.get("title")
    if not formato_ok:
        return "formato", None
    if tipo == "musica" and suporte is not True:
        return "espera", None  # a 1CE ainda não guarda músicas com voz (fase 1 sem deploy)
    return "pronto", None


def _musica_item(base_item, resp, nome, base, suporte, na1ce, ja, chave_feito, formato_ok=True):
    """Item de música com voz no plano. base = "pc:<id>" ou "1ce:<id>" (ou None)."""
    import musica
    titulo = bib.sem_ext(nome)
    x = na1ce["song"].get(bib.norm(titulo)) or na1ce["beat"].get(bib.norm(titulo))
    st, beat = _status(ja.get(chave_feito), x, suporte, formato_ok, "musica")
    return {**base_item, "titulo": titulo, "status": st, "beat": beat, "tipo": "musica", "base": base,
            "base_nome": musica.nome_base(base), "artista": (resp or {}).get("artista") or bib.sem_dicas(nome)[1]}


def _plano_local(raizes, na1ce, ja, suporte):
    """Beats das pastas deste PC que têm render WAV ou MP3, e as músicas com voz que estão nas pastas deles."""
    if raizes:
        raizes = [r for r in raizes if r]
    itens, sem = [], 0
    dec = bib.decisoes()
    for b in sorted(bib.beats().values(), key=lambda b: b["nome"].lower()):
        if raizes and not any(_dentro(b["pasta"], r) for r in raizes):
            continue
        comum = {"fonte": "local", "pid": "", "projeto": b.get("origem") or "PC", "duracao": None, "pasta": b["nome"]}
        if b.get("audio"):
            x = None
            for k in [b["nome"], *(b.get("renders") or [])]:
                x = na1ce["beat"].get(bib.norm(k))
                if x:
                    break
            st, beat = _status(ja.get(_chave_feito("local", b["id"])), x)
            if st == "pronto" and b.get("incerto"):
                st = "pergunta"
            itens.append({**comum, "fid": b["id"], "nome": os.path.basename(b["audio"]), "titulo": b["nome"],
                          "caminho": b["audio"], "status": st, "beat": beat, "tipo": "beat"})
        elif not b.get("perguntas"):
            sem += 1
        for p in b.get("perguntas") or []:
            if p.get("principal"):
                continue
            itens.append({**comum, "fid": f"{b['id']}~{p['fp'][:12]}", "nome": p["nome"], "titulo": bib.sem_ext(p["nome"]),
                          "caminho": os.path.join(b["pasta"], p["nome"]), "status": "pergunta", "beat": None, "tipo": None})
        for m in b.get("musicas") or []:
            fid = f"{b['id']}~{m['fp'][:12]}"
            it = {**comum, "fid": fid, "nome": m["nome"], "caminho": os.path.join(b["pasta"], m["nome"])}
            itens.append(_musica_item(it, dec.get("pcr:" + m["fp"]), m["nome"], "pc:" + b["id"], suporte, na1ce, ja,
                                      _chave_feito("local", fid), os.path.splitext(m["nome"])[1].lower() in OK_EXT))
    return itens, sem


def _remoto(item, chave, nome, na1ce, ja, chave_feito, suporte, formato_ok, dec):
    """Faixa do Samply ou arquivo do Drive: beat, música com voz (resposta da Review) ou pergunta."""
    resp = dec.get(chave) or {}
    dc = bib.dicas(nome)
    if resp.get("r") == "musica":
        return _musica_item(item, resp, nome, resp.get("base"), suporte, na1ce, ja, chave_feito, formato_ok)
    st, beat = _status(ja.get(chave_feito), na1ce["beat"].get(bib.norm(item["titulo"])), formato_ok=formato_ok)
    if st in ("pronto", "formato"):
        if resp.get("r") == "nada":
            st = "ignorado"
        elif dc["acapella"] and not resp:
            st = "acapella"
        elif dc["musica"] and not resp:
            st = "pergunta"
    return {**item, "status": st, "beat": beat, "tipo": "beat"}


def _plano_nuvem(na1ce, ja, suporte):
    """Arquivos de áudio do Google Drive escolhidos pela conta 1CE."""
    import gdrive_conta
    itens = []
    dec = bib.decisoes()
    for a in gdrive_conta.arquivos(fresco=True):
        if not a["audio"]:
            continue
        ext = a["ext"]  # do nome ou, sem extensão, do tipo que o Google informa
        fid = "gd:" + a["id"]
        it = {"fonte": "gdrive", "pid": NUVEM, "fid": fid, "projeto": "Picked files", "nome": a["nome"],
              "titulo": bib.sem_ext(a["nome"]), "caminho": "Google Drive › " + a["nome"], "duracao": None, "ext": ext}
        # mesma chave que _rodar grava
        itens.append(_remoto(it, fid, a["nome"], na1ce, ja, _chave_feito("gdrive", fid), suporte, ext in OK_EXT, dec))
    return itens


def _plano_samply(pids, na1ce, ja, suporte):
    projetos = {p["id"]: p for p in sv.samply_projetos()}
    itens = []
    dec = bib.decisoes()
    for pid in pids or []:
        p = projetos.get(pid)
        if not p:
            continue
        for f in sv.samply_faixas(pid, p["nome"], fresco=True):
            ext = os.path.splitext(f["nome"])[1].lower()
            it = {"fonte": "samply", "pid": pid, "fid": f["fid"], "projeto": p["nome"], "nome": f["nome"],
                  "titulo": f["titulo"], "caminho": f["caminho"], "duracao": f["duracao"]}
            itens.append(_remoto(it, "samply:" + f["fid"], f["nome"], na1ce, ja, f["fid"], suporte,
                                 not (ext in bib.AUDIO_TODOS and ext not in OK_EXT), dec))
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
    suporte = sv.onece_suporta_musica()
    sem = 0
    if fonte in PASTAS:
        raizes = [p for p in pids or [] if p != NUVEM]
        itens, sem = _plano_local(raizes, na1ce, ja, suporte) if raizes or not pids else ([], 0)
        if fonte == "drive" and (not pids or NUVEM in pids):
            import sessao
            if sessao.ativa():
                itens += _plano_nuvem(na1ce, ja, suporte)
                if juntar:
                    itens = _um_por_nome(itens)
    else:
        itens = _plano_samply(pids, na1ce, ja, suporte)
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
    fila.sort(key=lambda i: i.get("tipo") == "musica")  # beats antes: a música entra já ligada ao beat dela
    with _lock:
        JOB.update(ativo=True, parar=False, total=len(fila), feitos=0, falhas=0, atual=None, fim=None, motivo=None,
                   itens={i["fid"]: {"titulo": i["titulo"], "projeto": i["projeto"], "st": "fila",
                                     "tipo": i.get("tipo") or "beat"} for i in fila})
    threading.Thread(target=_rodar, args=(fila,), daemon=True).start()
    return status()


def _base_1ce(base, criados):
    """uuid do beat base na 1CE: criado nesta migração, migrado antes, ou achado pelo nome."""
    if not base:
        return None
    tipo, ident = base.split(":", 1)
    if tipo == "1ce":
        return ident
    if ("local", ident) in criados:
        return criados[("local", ident)]
    reg = feitos().get(_chave_feito("local", ident))
    if reg and reg.get("beat") and reg.get("tipo", "beat") == "beat":
        return str(reg["beat"])
    b = bib.beats().get(ident)
    if b:
        import stems
        o = stems.na_1ce(b, stems._indice_1ce())
        if o:
            return str(o["id"])
    return None


def _rodar(fila):
    criados = {}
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
                musica = i.get("tipo") == "musica"
                if musica and sv.onece_suporta_musica(fresco=True) is not True:
                    raise sv.ErroServico("1CE is not ready for songs with vocals yet. The song waits for the 1CE update.", 409)
                it(st="enviando")
                audio_id = sv.onece_enviar("audio", i["titulo"] + ext, data)
                if musica:
                    beat = sv.onece_criar_beat(i["titulo"], audio_id, tipo="song", base=_base_1ce(i.get("base"), criados),
                                               artista=i.get("artista"))
                else:
                    beat = sv.onece_criar_beat(i["titulo"], audio_id)
                    if i["fonte"] == "local" and "~" not in i["fid"]:
                        criados[("local", i["fid"])] = str(beat["id"])
                reg = {"beat": beat["id"], "titulo": i["titulo"], "projeto": i["projeto"], "ja_existia": bool(beat.get("reused")),
                       "fonte": i["fonte"], "quando": int(time.time()), "tipo": "musica" if musica else "beat"}
                if not musica and not beat.get("reused"):
                    # a 1CE já tinha uma música com o nome deste beat, sem beat base: liga ao beat novo
                    import musica as mu
                    ligou, aviso = mu.ligar_por_nome([i["titulo"]], beat["id"])
                    if ligou:
                        reg["musica"] = ligou
                    if aviso:
                        reg["aviso"] = aviso
                with _lock:
                    d = feitos()
                    d[_chave_feito(i["fonte"], i["fid"])] = reg
                    guarda.gravar(FEITOS, d)
                it(st="ok", beat=beat["id"], ja_existia=reg["ja_existia"], musica=reg.get("musica"), aviso=reg.get("aviso"))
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
