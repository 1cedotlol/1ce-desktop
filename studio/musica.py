# Som com voz (T167, fase 2). Uma música com voz feita num beat não é o beat: não pode virar o áudio do beat,
# nem receber os stems dele. Quando o nome ou a pasta sugere voz, o app pergunta em vez de decidir.
# Respostas guardadas em dados/musicas.json, por arquivo:
#   "mesmo"  = é o beat (ou uma versão dele)
#   "musica" = música com voz feita num beat (base) por um artista (opcional)
#   "nada"   = não tem a ver (outro beat, trecho, one-shot): o app ignora
# Chaves: "pcr:<marca do arquivo>" (render no PC), "samply:<fid>", "gd:<id>" (Drive pela 1CE), "1ce:<id>".
# Base: "pc:<id da pasta>" ou "1ce:<id>"; num render do PC a base é a própria pasta.
import threading, time
from urllib.parse import quote

import biblioteca as bib
import guarda
import servicos as sv

_lock = threading.Lock()
RESPOSTAS = ("mesmo", "musica", "nada")
PREFIXOS = ("pcr", "samply", "gd", "1ce")


def decisoes():
    return bib.decisoes()


def resposta(chave):
    return decisoes().get(chave) or {}


def _gravar(mudar):
    with _lock:
        d = bib.decisoes()
        mudar(d)
        guarda.gravar(bib.MUSICAS, d)


def rechavear(velho, novo):
    """A pasta do beat mudou de nome pelo Studio: as músicas continuam ligadas a ela."""
    if velho == novo:
        return

    def mudar(d):
        for reg in d.values():
            if reg.get("base") == "pc:" + velho:
                reg["base"] = "pc:" + novo
    _gravar(mudar)


# ---------- índices ----------
def _onece_itens():
    if not sv.contas.ler("onece"):
        return None
    try:
        return sv.onece_beats()
    except sv.ErroServico:
        return None


def indice_1ce(itens=None, tipo="beat"):
    """norm(título ou nome do áudio) -> item da 1CE do tipo pedido. O primeiro item vence."""
    itens = _onece_itens() if itens is None else itens
    if itens is None:
        return None
    idx = {}
    for x in itens:
        if sv.tipo_1ce(x) != tipo:
            continue
        for k in (x.get("title"), x.get("audio_name")):
            if k:
                idx.setdefault(bib.norm(k), x)
    return idx


def _titulo_1ce(x):
    return (x.get("title") or "").strip() or bib.sem_ext(x.get("audio_name") or "") or "(untitled)"


def _beat_pc(b):
    return {"chave": "pc:" + b["id"], "nome": b["nome"], "onde": b.get("lugar") or b.get("origem"),
            "ouvir": f"/audio?id={b['id']}" if b.get("audio") and not b.get("incerto") else None}


def _beat_1ce(x):
    return {"chave": "1ce:" + str(x["id"]), "nome": _titulo_1ce(x), "onde": "1CE",
            "ouvir": f"/api/acervo/ouvir?o={int(x['audio_file_id'])}&n={quote(x.get('audio_name') or '')}"
            if x.get("audio_file_id") else None}


def aproximado_1ce(idx_1ce):
    """Beats da 1CE no formato do índice de nomes.py, para achar a base por nome parecido ("OLD TAPE" ~ "OLD TAPE 130 Bm")."""
    import nomes
    out, vistos = [], set()
    for x in (idx_1ce or {}).values():
        if str(x["id"]) in vistos:
            continue
        vistos.add(str(x["id"]))
        nome = _titulo_1ce(x)
        bpm, tom = bib.parse_name(nome)
        out.append(nomes.entrada({"id": str(x["id"]), "nome": nome, "bpm": bpm, "tom": tom, "_x": x,
                                  "renders": [bib.sem_ext(x.get("audio_name") or "")]}))
    return out


def base_para(nome, idx_pc, idx_1ce, sem=None, aprox=None):
    """Beat em que a música provavelmente foi feita: pelo título sem o "ft"/"vocals"."""
    import nomes
    base, _ = bib.sem_dicas(nome)
    if not base:
        return None
    for c in nomes.candidatos(base, idx_pc, 2):
        if c["score"] >= 0.6 and ("pc:" + c["id"]) != sem:
            b = bib.beats().get(c["id"])
            if b:
                return _beat_pc(b)
    x = (idx_1ce or {}).get(bib.norm(base))
    if x and ("1ce:" + str(x["id"])) != sem:
        return _beat_1ce(x)
    if aprox is None:
        aprox = aproximado_1ce(idx_1ce)
    por_id = {e[0]["id"]: e[0]["_x"] for e in aprox}
    for c in nomes.candidatos(base, aprox, 2):
        if c["score"] >= 0.6 and ("1ce:" + c["id"]) != sem:
            return _beat_1ce(por_id[c["id"]])
    return None


def ligar_por_nome(nomes_beat, beat_id):
    """Beat recém-criado na 1CE: uma música da 1CE com o mesmo nome e ainda sem beat base passa a apontar para ele.
    Só com nome igual e sem sinal de voz no nome (o vínculo automático do contrato). Devolve (música ligada, aviso)."""
    idx = indice_1ce(tipo="song")
    m = next((idx[bib.norm(k)] for k in nomes_beat if k and bib.norm(k) in idx), None) if idx else None
    if not m or m.get("base_beat_id") or bib.tem_voz(_titulo_1ce(m)) or str(m["id"]) == str(beat_id):
        return None, None
    titulo = _titulo_1ce(m)
    try:
        sv.onece_editar(m["id"], {"baseBeatId": str(beat_id)})
        return titulo, None
    except sv.ErroServico as e:
        return None, f"The beat was created, but linking the song {titulo!r} to it failed: {e}"[:300]


def nome_base(base):
    """Nome para mostrar de uma base salva ("pc:<id>" ou "1ce:<id>")."""
    if not base:
        return None
    tipo, ident = base.split(":", 1)
    if tipo == "pc":
        b = bib.beats().get(ident)
        return b["nome"] if b else None
    x = next((x for x in (_onece_itens() or []) if str(x["id"]) == ident), None)
    return _titulo_1ce(x) if x else None


# ---------- fila da Review › Songs ----------
def fila():
    import nomes
    dec = decisoes()
    itens, fontes = [], {}
    todos = bib.beats()
    idx_pc = [nomes.entrada(b) for b in todos.values()]
    o_itens = _onece_itens()
    idx_b = indice_1ce(o_itens) if o_itens is not None else None
    suporte = sv.onece_suporta_musica() if o_itens is not None else None
    aprox = aproximado_1ce(idx_b)

    # 1. renders das pastas do PC
    n_pc = 0
    for b in todos.values():
        grupos = {}
        for p in b.get("perguntas") or []:
            grupos.setdefault(bib.sem_ext(p["nome"]).lower(), []).append(p)
        for ps in grupos.values():
            p = ps[0]
            n_pc += 1
            itens.append({
                "chave": "pcr:" + p["fp"], "extras": ["pcr:" + x["fp"] for x in ps[1:]], "tipo": "pc",
                "nome": p["nome"], "outros": [x["nome"] for x in ps[1:]], "onde": b["nome"], "lugar": b.get("lugar"),
                "ouvir": f"/audio?id={b['id']}&r={quote(p['nome'])}", "dur": p.get("dur"), "voz": p.get("voz"),
                "principal": p.get("principal"), "artista": p.get("artista"),
                "titulo": bib.sem_ext(p["nome"]),
                "beat": None if p.get("principal") else _beat_pc(b),
                "opcoes": list(RESPOSTAS), "data": b.get("data") or ""})
    fontes["pc"] = {"n": n_pc}

    # 2. Samply: faixas com "ft", "vocals"… no nome
    if sv.contas.ler("samply"):
        try:
            n = 0
            for f in sv.samply_catalogo():
                if "stem" in (f.get("caminho") or "").lower() or "samply:" + f["fid"] in dec:
                    continue
                dc = bib.dicas(f["nome"])
                if not dc["musica"] or dc["acapella"]:
                    continue
                n += 1
                itens.append({
                    "chave": "samply:" + f["fid"], "extras": [], "tipo": "samply", "nome": f["nome"],
                    "onde": f["projeto"], "lugar": "Samply",
                    "ouvir": f"/api/acervo/ouvir?pid={quote(f['pid'])}&fid={quote(f['fid'])}&n={quote(f['nome'])}",
                    "dur": f.get("duracao"), "voz": True, "artista": bib.sem_dicas(f["nome"])[1],
                    "titulo": f["titulo"], "beat": base_para(f["nome"], idx_pc, idx_b, aprox=aprox),
                    "opcoes": list(RESPOSTAS), "data": _data(f.get("criado"))})
            fontes["samply"] = {"n": n}
        except sv.ErroServico as e:
            fontes["samply"] = {"erro": str(e)}

    # 3. Google Drive pela conta 1CE
    try:
        import gdrive_conta, sessao
        if sessao.ativa() and gdrive_conta.status()["conectado"]:
            n = 0
            for a in gdrive_conta.arquivos():
                if not a["audio"] or "gd:" + a["id"] in dec:
                    continue
                dc = bib.dicas(a["nome"])
                if not dc["musica"] or dc["acapella"]:
                    continue
                n += 1
                itens.append({
                    "chave": "gd:" + a["id"], "extras": [], "tipo": "gd", "nome": a["nome"], "onde": "Google Drive",
                    "lugar": "Google Drive", "ouvir": f"/api/acervo/ouvir?gd={quote(a['id'])}&n={quote(a['nome'])}",
                    "voz": True, "artista": bib.sem_dicas(a["nome"])[1], "titulo": bib.sem_ext(a["nome"]),
                    "beat": base_para(a["nome"], idx_pc, idx_b, aprox=aprox), "opcoes": list(RESPOSTAS), "data": _data(a.get("mod"))})
            fontes["drive"] = {"n": n}
    except sv.ErroServico as e:
        fontes["drive"] = {"erro": str(e)}

    # 4. biblioteca da 1CE: itens que ainda são beat mas têm voz no nome
    if o_itens is not None:
        n = 0
        for x in o_itens:
            ch = "1ce:" + str(x["id"])
            if sv.tipo_1ce(x) == "song" or ch in dec:
                continue
            nome = _titulo_1ce(x)
            dc = bib.dicas(nome)
            if not dc["musica"] or dc["acapella"] or x.get("song_count"):
                continue
            n += 1
            item = {"chave": ch, "extras": [], "tipo": "1ce", "nome": nome, "onde": "1CE library", "lugar": "1CE",
                    "ouvir": _beat_1ce(x)["ouvir"], "voz": True, "artista": bib.sem_dicas(nome)[1], "titulo": nome,
                    "beat": base_para(nome, idx_pc, idx_b, sem=ch, aprox=aprox), "opcoes": list(RESPOSTAS),
                    "data": (x.get("created_at") or "")[:10], "remoto": True}
            if suporte is not True:
                item["opcoes"] = ["mesmo", "nada"]
                item["aviso"] = "1CE is not ready for songs with vocals yet. This one can be marked after the 1CE update."
            itens.append(item)
        fontes["onece"] = {"n": n}
    elif sv.contas.ler("onece"):
        fontes["onece"] = {"erro": "1CE did not answer. The 1CE items were not checked."}

    itens.sort(key=lambda i: i.get("data") or "", reverse=True)
    pasta_de = {"pcr:" + r["fp"]: c["nome"] for c in bib.CACHE["cru"].values() for r in c["_rs"] if r["fp"]}
    feitas = [{"chave": k, "r": v.get("r"), "nome": v.get("nome") or k, "base": v.get("base"),
               "base_nome": nome_base(v.get("base")) or pasta_de.get(k), "artista": v.get("artista"),
               "quando": v.get("quando") or 0,
               "remoto": bool(v.get("remoto"))}
              for k, v in dec.items() if v.get("r") in RESPOSTAS]
    feitas.sort(key=lambda x: x["quando"], reverse=True)
    return {"itens": itens, "fontes": fontes, "suporte": suporte, "feitas": feitas[:200]}


def _data(v):
    if isinstance(v, (int, float)) and v > 0:
        return time.strftime("%Y-%m-%d", time.localtime(v / 1000 if v > 1e11 else v))
    return v[:10] if isinstance(v, str) else ""


def pendentes():
    """Quantas perguntas do PC estão abertas (sem rede): para o número na aba."""
    return sum(len({bib.sem_ext(p["nome"]).lower() for p in b.get("perguntas") or []}) for b in bib.beats().values())


# ---------- responder ----------
def _id_1ce_de(base):
    """uuid da 1CE para a base da música: direto, ou o beat da 1CE com o nome da pasta do PC."""
    if not base:
        return None
    tipo, ident = base.split(":", 1)
    if tipo == "1ce":
        return ident
    b = bib.beats().get(ident)
    if not b:
        return None
    import stems
    o = stems.na_1ce(b, indice_1ce())
    return str(o["id"]) if o else None


def decidir(chave, r, base=None, artista=None, nome=None, confirmar=False, extras=()):
    chaves = [chave] + [c for c in (extras or []) if c != chave]
    if len(chaves) > 20:
        raise ValueError("Too many files at once.")
    for c in chaves:
        if not isinstance(c, str) or len(c) > 200 or ":" not in c or c.split(":", 1)[0] not in PREFIXOS \
                or not c.split(":", 1)[1] or c.split(":", 1)[0] != chave.split(":", 1)[0]:
            raise ValueError("Invalid file.")
    if r not in RESPOSTAS + (None,):
        raise ValueError("Invalid answer.")
    tipo, ident = chave.split(":", 1)
    if tipo == "pcr" and r is not None:
        bib.beats()
        conhecidos = {"pcr:" + x["fp"] for c in bib.CACHE["cru"].values() for x in c["_rs"] if x["fp"]}
        if any(c not in conhecidos for c in chaves):
            raise ValueError("This file is no longer in the PC folders. Refresh and try again.")
    if r == "nada" or r is None:
        base = None
    if tipo == "pcr":
        base = None  # a base de um render do PC é a pasta dele
    if base is not None:
        if not isinstance(base, str) or ":" not in base or base.split(":", 1)[0] not in ("pc", "1ce") or len(base) > 120:
            raise ValueError("Invalid base beat.")
        if base.startswith("pc:") and base[3:] not in bib.beats():
            raise ValueError("This beat is no longer in the PC folders.")
        if base == chave:
            raise ValueError("A song cannot be its own base beat.")
    artista = (" ".join(str(artista or "").split())[:80] or None) if r == "musica" else None
    nome = " ".join(str(nome or "").split())[:200] or None
    antes = resposta(chave)

    # a 1CE só muda com confirmação e quando a fase 1 já está no ar
    if tipo == "1ce":
        if r == "musica" or (r is None and antes.get("remoto")):
            if not confirmar:
                raise ValueError("Confirm the change on 1CE first.")
            if r == "musica":
                corpo = {"trackType": "song"}
                bid = _id_1ce_de(base)
                if bid and bid != ident:
                    corpo["baseBeatId"] = bid
                if artista:
                    corpo["artistName"] = artista
                p = sv.onece_editar(ident, corpo)
                if p.get("track_type") != "song":
                    raise sv.ErroServico("1CE did not confirm the change. Check the item on 1CE.", 502)
            else:
                p = sv.onece_editar(ident, {"trackType": "beat"})
                if p.get("track_type") not in (None, "beat"):
                    raise sv.ErroServico("1CE did not confirm the change. Check the item on 1CE.", 502)

    def mudar(d):
        for c in chaves:
            if r is None:
                d.pop(c, None)
            else:
                d[c] = {k: v for k, v in {"r": r, "base": base, "artista": artista, "nome": nome or antes.get("nome"),
                                           "quando": int(time.time()),
                                           "remoto": True if (tipo == "1ce" and r == "musica") else None}.items()
                        if v is not None}
    _gravar(mudar)

    # efeitos locais
    if tipo == "pcr":
        bib.reaplicar()
    elif tipo == "samply":
        import nomes
        for c in chaves:
            fid = c.split(":", 1)[1]
            if r == "mesmo" and base and base.startswith("pc:"):
                nomes.ligar(fid, base[3:])
            elif r in ("musica", "nada"):
                nomes._grava(fid, local="")  # não liga mais ao beat (nem sugere o nome dele)
            elif r is None and antes.get("r") in ("musica", "nada", "mesmo"):
                nomes._grava(fid, local=None)  # volta a ligar sozinho, como antes da resposta
    return resposta(chave) or {"r": None}
