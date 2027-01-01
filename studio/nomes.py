# Revisão de nomes: liga cada faixa do Samply ao beat do PC, sugere um nome no padrão
# "título BPM tom @assinatura" e aplica o nome novo no Samply e/ou na pasta do PC.
import os, re, threading, time

import biblioteca as bib
import guarda
import servicos as sv

ESTADO = os.path.join(bib.DADOS, "nomes.json")
NOTE = r"[a-g][#b]?(?:maj|min|m)?"
BPM = r"(?:[4-9]\d|1\d\d|2[0-4]\d)(?:\.\d+)?"
META_FIM = re.compile(rf"^(?P<t>.*?)\s*\b(?:(?P<bpm>{BPM})\s*(?:bpm)?(?:\s+(?P<key>{NOTE}))?|(?P<key2>{NOTE})\s+(?P<bpm2>{BPM})\s*(?:bpm)?)$", re.I)
META_INI = re.compile(rf"^(?:(?P<key>{NOTE})\s+(?P<bpm>{BPM})|(?P<bpm2>{BPM})\s*(?:bpm)?\s+(?P<key2>{NOTE}))\b\s*(?P<t>.*)$", re.I)
CREDITO = re.compile(r"^\s*prod(?:\.|uced)?(?:\s+by)?\s+@?[\w.]+\s*[-_]?\s+(?=\S)", re.I)
PROIBIDO = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
RESERVADO = re.compile(r"(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\..*)?", re.I)
_lock = threading.Lock()


def estado():
    return guarda.ler(ESTADO, {})


def _grava(fid, **kw):
    with _lock:
        d = estado()
        reg = {**d.get(fid, {}), **kw}
        d[fid] = {k: v for k, v in reg.items() if v is not None}
        guarda.gravar(ESTADO, d)


# ---------- comparação ----------
def entrada(b):
    return (b, bib.norm(b["nome"]), set(bib.palavras(b["nome"])), {bib.norm(r) for r in b.get("renders") or []})


def _indice():
    return [entrada(b) for b in bib.beats().values()]


def candidatos(nome, idx, n=4):
    alvo = bib.norm(nome)
    pal = set(bib.palavras(nome))
    bpm, _ = bib.parse_name(nome)
    tom = _partes(nome)[2] if pal else None
    out = []
    for b, nb, pb, rs in idx:
        if alvo and (alvo == nb or alvo in rs):
            s = 1.0
        elif pal and pb:
            j = len(pal & pb) / len(pal | pb)
            if not j:
                continue
            s = j * 0.85
            if bpm and b["bpm"]:
                s += 0.12 if bpm == b["bpm"] else -0.15
            if tom and b["tom"] and tom != b["tom"].lower():
                s -= 0.2
        else:
            continue
        if s >= 0.35:
            out.append((round(min(s, 1.0), 2), b))
    out.sort(key=lambda x: (-x[0], x[1]["nome"]))
    return [{"id": b["id"], "nome": b["nome"], "score": s} for s, b in out[:n]]


# ---------- sugestão de nome ----------
def _partes(nome):
    base = bib.notas(bib.sem_ext(nome)).strip()
    hs = re.findall(r"@[\w.]+", base)
    meus = {t.lower() for t in bib.tags()}
    collabs = [h for h in hs if h.lower() not in meus]
    s = CREDITO.sub("", re.sub(r"@[\w.]+", " ", base))
    for t in meus:
        s = re.sub(rf"(?i)^\s*{re.escape(t.lstrip('@'))}\b", " ", s)
    s = re.sub(r"(?i)\b(?:prod(?:\.|uced)?(?:\s+by)?|ft\.?|feat\.?)\s*$", " ", " ".join(s.split()))
    s = re.sub(r"(?i)(?:\s+x)+\s*$", "", " " + s)
    s = re.sub(r"(?i)^(?:\s*(?:x|&|,)(?=\s))+", "", s).strip(" -_")
    titulo, bpm, key = s, None, None
    m = META_FIM.match(s)
    if m and (m["bpm"] or m["bpm2"]):
        titulo, bpm, key = m["t"], m["bpm"] or m["bpm2"], m["key"] or m["key2"]
    else:
        m = META_INI.match(s)
        if m and m["t"]:
            titulo, bpm, key = m["t"], m["bpm"] or m["bpm2"], m["key"] or m["key2"]
    titulo = re.sub(r"(?i)\s+(?:x|ft\.?|feat\.?|-)\s*$", "", titulo.strip(" -_")).strip()
    if re.fullmatch(rf"(?i){NOTE}|{BPM}", titulo or "x"):
        titulo = ""
    return titulo, bpm, (key.lower() if key else None), collabs


def sugerir(nome_samply, beat=None):
    titulo, bpm, key, collabs = _partes(nome_samply)
    origem = {}
    if beat:
        t2, b2, k2, c2 = _partes(beat["nome"])
        if not titulo and t2:
            titulo, origem["titulo"] = t2, "pasta do PC"
        if not bpm and b2:
            bpm, origem["bpm"] = b2, "pasta do PC"
        if not key and k2:
            key, origem["tom"] = k2, "pasta do PC"
        for c in c2:
            if c.lower() not in {x.lower() for x in collabs}:
                collabs.append(c)
        if not bpm and beat.get("flp"):
            bpm = bib.bpm_do_flp(beat["flp"])
            if bpm:
                origem["bpm"] = "projeto do FL"
    tg = bib.tags()
    pedacos = [titulo, bpm, key, tg[0] if tg else None]
    nome = " ".join(p for p in pedacos if p)
    if collabs:
        nome += " x " + " x ".join(collabs)
    falta = [k for k, v in (("title", titulo), ("BPM", bpm), ("key", key)) if not v]
    return {"nome": nome if titulo else "", "falta": falta, "origem": origem}


# ---------- lista para a tela ----------
def lista(pid):
    proj = next((p for p in sv.samply_projetos() if p["id"] == pid), None)
    if not proj:
        raise sv.ErroServico("Project not found on Samply.", 404)
    faixas = sv.samply_faixas(pid, proj["nome"])
    idx = _indice()
    todos = bib.beats()
    est = estado()
    dec = bib.decisoes()
    out = []
    for f in faixas:
        e = est.get(f["fid"], {})
        resp = dec.get("samply:" + f["fid"]) or {}
        voz = bib.tem_voz(f["nome"])
        cands = candidatos(f["nome"], idx)
        base_nome = bib.sem_dicas(f["nome"])[0] if voz else None
        if base_nome:
            # "square ft Nelso" também procura o beat "square"
            melhores = {c["id"]: c for c in cands}
            for c in candidatos(base_nome, idx):
                if c["score"] > melhores.get(c["id"], {"score": -1})["score"]:
                    melhores[c["id"]] = c
            cands = sorted(melhores.values(), key=lambda c: (-c["score"], c["nome"]))[:4]
        pergunta = None
        if "local" in e:
            local = todos.get(e["local"]) if e["local"] else None
            escolhido = bool(e["local"])
        else:
            local = todos.get(cands[0]["id"]) if cands and cands[0]["score"] >= 0.6 else None
            escolhido = False
            if local and not resp and voz != bib.tem_voz(local["nome"]):
                # um lado tem "ft"/"vocals" e o outro não: pode ser uma música com voz feita no beat
                pergunta, local = {"id": local["id"], "nome": local["nome"], "score": cands[0]["score"],
                                   "ouvir": f"/audio?id={local['id']}" if local["audio"] else None}, None
        sug = sugerir(f["nome"], local)
        titulo = f["titulo"]
        if e.get("ok") and e.get("nome") not in (None, titulo):
            e = {**e, "ok": None}  # o nome mudou fora do Studio: volta para revisar
        if resp.get("r") == "musica":
            situacao, local = "musica", None
        elif e.get("ok"):
            situacao = "conferido"
        elif pergunta:
            situacao = "pergunta"
        elif not local:
            situacao = "sem_par"
        elif sug["falta"]:
            situacao = "falta"
        elif sug["nome"] == titulo and sug["nome"] == local["nome"]:
            situacao = "igual"
        else:
            situacao = "diferente"
        musica = None
        if resp.get("r") == "musica":
            import musica as mu
            musica = {"base": resp.get("base"), "base_nome": mu.nome_base(resp.get("base")), "artista": resp.get("artista")}
        out.append({**f, "sugestao": "" if musica else sug["nome"], "falta": sug["falta"], "origem": sug["origem"],
                     "local": {"id": local["id"], "nome": local["nome"], "audio": bool(local["audio"]),
                               "pasta": local["pasta"]} if local else None,
                     "escolhido": escolhido, "candidatos": cands, "situacao": situacao,
                     "pergunta": pergunta, "musica": musica, "resposta": resp.get("r"),
                     "artista": bib.sem_dicas(f["nome"])[1] if voz else None})
    return {"projeto": proj, "faixas": out, "tags": bib.tags()}


def marcar(fid, ok, nome=None, local=None):
    kw = {"ok": int(time.time()) if ok else None, "nome": nome}
    if local is not None:
        kw["local"] = local or ""
    _grava(fid, **kw)


def ligar(fid, local_id):
    if local_id and local_id not in bib.beats():
        raise ValueError("This beat is no longer in the PC folders.")
    _grava(fid, local=local_id or "")


def sugestao_para(fid_nome, local_id):
    b = bib.beats().get(local_id) if local_id else None
    return sugerir(fid_nome, b)


# ---------- renomear ----------
def nome_valido(nome):
    if (not nome or len(nome) > 120 or nome.endswith((".", " ")) or PROIBIDO.search(nome)
            or RESERVADO.fullmatch(nome)):
        raise ValueError("Windows cannot use this name (it has a forbidden character or is too long).")


def _dentro(p):
    rp = os.path.realpath(p).lower()
    return any(rp.startswith(os.path.realpath(r).lower() + os.sep) for r in bib.config()["pastas"])


def renomear_pc(local_id, novo):
    """Renomeia a pasta do beat, o projeto .flp e o áudio principal para o nome novo. Desfaz tudo se algo falhar."""
    b = bib.beats().get(local_id)
    if not b:
        raise ValueError("This beat is no longer in the PC folders.")
    pasta = b["pasta"]
    if not _dentro(pasta) or not os.path.isdir(pasta):
        raise ValueError("The beat folder is outside the configured folders.")
    flps = [f for f in os.listdir(pasta) if f.lower().endswith(".flp")]
    if len(flps) != 1:
        raise ValueError(f"The folder has {len(flps)} .flp projects; rename it in Explorer so the wrong file is not changed.")
    pares = [(os.path.join(pasta, flps[0]), os.path.join(pasta, novo + ".flp"))]
    # o MP3 que o export deixou na pasta MP3 fica onde está; só o áudio dentro da pasta do beat muda de nome.
    # Se a pasta tem renders em dúvida (beat ou música com voz?), nenhum áudio muda de nome.
    if b["audio"] and not b.get("incerto") and os.path.isfile(b["audio"]) and \
            os.path.normcase(os.path.dirname(b["audio"])) == os.path.normcase(pasta):
        pares.append((b["audio"], os.path.join(pasta, novo + os.path.splitext(b["audio"])[1].lower())))
    destino = os.path.join(os.path.dirname(pasta), novo)
    if os.path.normcase(destino) != os.path.normcase(pasta) and os.path.exists(destino):
        raise ValueError("Another folder already has this name.")
    for velho, novo_ in pares:
        if os.path.normcase(velho) != os.path.normcase(novo_) and os.path.exists(novo_):
            raise ValueError(f"A file named {os.path.basename(novo_)} is already in the folder.")
    feitos, pasta_movida = [], False
    try:
        for velho, novo_ in pares:
            if velho != novo_:
                os.rename(velho, novo_)
                feitos.append((velho, novo_))
        if pasta != destino:
            os.rename(pasta, destino)
            pasta_movida = True
    except OSError:
        if pasta_movida:
            os.rename(destino, pasta)
        for velho, novo_ in reversed(feitos):
            os.rename(novo_, velho)
        raise
    novo_id = bib.bid_de(destino)
    rechavear(local_id, novo_id)
    bib.beats(force=True)
    return {"id": novo_id, "pasta": destino, "mudou": bool(feitos or pasta_movida)}


def rechavear(velho, novo):
    """Mantém votos e ligações quando o beat muda de pasta pelo Studio."""
    if velho == novo:
        return
    with _lock:
        d = estado()
        mudou = False
        for reg in d.values():
            if reg.get("local") == velho:
                reg["local"] = novo
                mudou = True
        if mudou:
            guarda.gravar(ESTADO, d)
    import musica, stems
    stems.rechavear(velho, novo)
    musica.rechavear(velho, novo)


def aplicar(pid, fid, atual, novo, local_id, no_samply, no_pc):
    novo = " ".join((novo or "").split())
    nome_valido(novo)
    if not no_samply and not no_pc:
        raise ValueError("Choose where to apply the name (Samply, PC or both).")
    res = {"samply": False, "pc": False}
    novo_local = local_id
    if no_pc:
        if not local_id:
            raise ValueError("Choose the PC beat before renaming the folder.")
        r = renomear_pc(local_id, novo)
        res["pc"], novo_local = r["mudou"], r["id"]
    if no_samply:
        ext = os.path.splitext(atual)[1]
        alvo = novo + (ext if ext.lower() in bib.AUDIO_TODOS else "")
        try:
            res["samply"] = sv.samply_renomear(pid, fid, atual, alvo)
        except sv.ErroServico as e:
            if no_pc and res["pc"]:
                raise sv.ErroServico(f"The PC folder was renamed, but Samply failed: {e}", e.code)
            raise
        final = bib.sem_ext(alvo)
    else:
        final = bib.sem_ext(atual)
    marcar(fid, True, nome=final, local=novo_local)
    return {**res, "local": novo_local, "nome": final}
