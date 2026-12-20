# Revisão de stems: toca as faixas de cada beat (direto do zip ou da pasta), guarda o voto
# 🟢/🔴 e, quando o usuário confirma, envia os stems para o beat certo na 1CE.
import array, glob, io, os, re, shutil, subprocess, threading, time, zipfile
from collections import OrderedDict
from concurrent.futures import ThreadPoolExecutor

import biblioteca as bib
import servicos as sv

VOTOS = os.path.join(bib.DADOS, "stems-votos.json")
ENVIOS = os.path.join(bib.DADOS, "stems-envios.json")
# votos antigos do player do Ron, importados uma vez só
RON = os.environ.get("STUDIO_VOTOS_RON", os.path.join(os.path.dirname(bib.HERE), "..",
                     "agent-868b8818-80f0-46ff-b97e-4f2bcc53c870", "stems-player"))
AUD = (".wav", ".mp3", ".aif", ".aiff", ".flac")
MAX_FAIXAS = 48
CHEIO = {"master", "current", "full", "full mix", "mix", "beat", "2track", "2 track", "mixdown"}
MB = sv.MB
_lock = threading.Lock()
_vlock = threading.Lock()


# ---------- ffmpeg ----------
def _achar_ffmpeg():
    p = os.environ.get("STUDIO_FFMPEG") or shutil.which("ffmpeg")
    if p and os.path.isfile(p):
        return p
    try:
        import imageio_ffmpeg
        return imageio_ffmpeg.get_ffmpeg_exe()
    except Exception:
        pass
    achados = glob.glob(os.path.join(os.path.dirname(os.__file__), "site-packages", "imageio_ffmpeg", "binaries", "ffmpeg*.exe"))
    return achados[0] if achados else None


FF = _achar_ffmpeg()


def ff(entrada, *args):
    """entrada = caminho de arquivo ou bytes. Devolve a saída do ffmpeg em bytes."""
    if not FF:
        raise sv.ErroServico("ffmpeg was not found on this PC (it is needed to play stems).", 500)
    arquivo = isinstance(entrada, str)
    src = ["-nostdin", "-i", entrada] if arquivo else ["-i", "pipe:0"]
    r = subprocess.run([FF, "-v", "error", *src, *args, "pipe:1"], input=None if arquivo else entrada,
                       capture_output=True, creationflags=0x08000000, timeout=300)
    if r.returncode:
        raise sv.ErroServico("Could not read one of the audio files: " + r.stderr.decode(errors="replace")[-160:], 422)
    return r.stdout


# ---------- votos ----------
def votos():
    v = bib.ler_json(VOTOS, None)
    if v is None:
        v = _importar_ron()
        bib.gravar_json(VOTOS, v)
    return v


def _importar_ron():
    conf = bib.ler_json(os.path.join(RON, "conferidos.json"), {})
    lista = bib.ler_json(os.path.join(RON, "beats.json"), [])
    if not conf:
        return {}
    todos = bib.beats()
    por_pasta = {os.path.normcase(os.path.normpath(b["pasta"])): b["id"] for b in todos.values()}
    por_nome = {}
    for b in todos.values():
        por_nome.setdefault(bib.norm(b["nome"]), b["id"])
    src = {x["name"]: x.get("src") for x in lista if isinstance(x, dict)}
    out = {}
    for nome, v in conf.items():
        if v not in ("ok", "no"):
            continue
        bid = None
        if src.get(nome):
            bid = por_pasta.get(os.path.normcase(os.path.normpath(os.path.dirname(src[nome]))))
        bid = bid or por_nome.get(bib.norm(nome))
        if bid:
            out[bid] = {"v": v, "por": "Ron", "quando": 0}
    return out


def votar(bid, v):
    if v not in ("ok", "no", None):
        raise ValueError("Invalid vote.")
    if bid not in bib.beats():
        raise ValueError("This beat is no longer in the PC folders.")
    with _vlock:
        d = votos()
        if v:
            d[bid] = {"v": v, "por": "Studio", "quando": int(time.time())}
        else:
            d.pop(bid, None)
        bib.gravar_json(VOTOS, d)
    return d.get(bid)


def rechavear(velho, novo):
    for arq in (VOTOS, ENVIOS):
        with _vlock:
            d = bib.ler_json(arq, None)
            if d and velho in d:
                d[novo] = d.pop(velho)
                bib.gravar_json(arq, d)
    with _lock:
        _cache.pop(velho, None)


# ---------- ligação com a 1CE ----------
def _indice_1ce(tipo="beat"):
    """Itens da 1CE por nome. Os stems vão só para beats: uma música com voz nunca recebe os stems do beat."""
    import musica
    return musica.indice_1ce(tipo=tipo)


def na_1ce(b, idx):
    if not idx:
        return None
    for k in [b["nome"], *(b.get("renders") or [])]:
        x = idx.get(bib.norm(k))
        if x:
            return {"id": x["id"], "titulo": x.get("title"), "stems": bool(x.get("stems_file_id")),
                    "audio": x.get("audio_file_id"), "base": x.get("base_beat_id")}
    return None


def bloqueio(b):
    """Por que o app não cria o beat na 1CE com este render (ou None)."""
    if b.get("incerto"):
        return "This folder has renders that may be songs with vocals. Answer in Review › Songs which one is the beat first."
    if not b.get("audio") and b.get("perguntas"):
        return "The only renders in this folder may be songs with vocals. Answer in Review › Songs first."
    return None


def fila():
    v = votos()
    envios = bib.ler_json(ENVIOS, {})
    idx = _indice_1ce() if sv.contas.ler("onece") else None
    idx_m = _indice_1ce("song") if idx is not None else None
    out = []
    for b in bib.beats().values():
        if not b.get("stems"):
            continue
        o = na_1ce(b, idx)
        m = None if o else na_1ce(b, idx_m)
        out.append({"id": b["id"], "nome": b["nome"], "origem": b["origem"], "data": b["data"], "bpm": b["bpm"],
                    "tom": b["tom"], "zip": b["stems"].lower().endswith(".zip"), "audio": bool(b["audio"]),
                    "voto": (v.get(b["id"]) or {}).get("v"), "por": (v.get(b["id"]) or {}).get("por"),
                    "onece": o, "musica1ce": m, "bloqueio": None if o else bloqueio(b),
                    "enviado": envios.get(b["id"])})
    out.sort(key=lambda x: x["data"], reverse=True)
    return {"beats": out, "onece": idx is not None, "ffmpeg": bool(FF)}


# ---------- leitura das faixas ----------
def _entradas(src):
    """Lista (nome, abrir) das faixas de áudio dentro do zip ou da pasta de stems."""
    if os.path.isdir(src):
        return [(f, os.path.join(src, f)) for f in sorted(os.listdir(src), key=str.lower)
                if f.lower().endswith(AUD) and os.path.isfile(os.path.join(src, f))]
    out = []
    with zipfile.ZipFile(src) as z:
        for i in z.infolist():
            nome = i.filename.replace("\\", "/")
            if i.is_dir() or "__MACOSX" in nome or os.path.basename(nome).startswith("._") or not nome.lower().endswith(AUD):
                continue
            out.append((os.path.basename(nome), i.filename))
    out.sort(key=lambda x: x[0].lower())
    return out


def _rotulos(nomes):
    bases = [os.path.splitext(n)[0] for n in nomes]
    c = os.path.commonprefix(bases) if len(bases) > 1 else ""
    cortes = [c.rfind("_") + 1 if "_" in c else 0, c.rfind(" - ") + 3 if " - " in c else 0]
    c = c[:max(cortes)]
    out = []
    for b in bases:
        r = re.sub(r"\s*@[\w.]+", "", b[len(c):] or b).strip(" -_")
        out.append(r or b)
    return out


_cache = OrderedDict()
_pool = ThreadPoolExecutor(max_workers=max(2, min(6, (os.cpu_count() or 4) // 2)))


def _processa(src, alvo):
    if os.path.isdir(src):
        dado = alvo
    else:
        with zipfile.ZipFile(src) as z:
            dado = z.read(alvo)
    a = array.array("h", ff(dado, "-ac", "1", "-ar", "8000", "-f", "s16le"))
    passo = max(1, len(a) // 400)
    picos = [round(max((abs(x) for x in a[k * passo:(k + 1) * passo]), default=0) / 32768 * 100) for k in range(400)]
    mp3 = ff(dado, "-vn", "-ac", "1", "-ar", "22050", "-b:a", "64k", "-f", "mp3")
    return picos, mp3


def faixas(bid):
    with _lock:
        if bid in _cache:
            _cache.move_to_end(bid)
            return _cache[bid]
    b = bib.beats().get(bid)
    if not b or not b.get("stems") or not os.path.exists(b["stems"]):
        raise sv.ErroServico("This beat has no stems on this PC.", 404)
    ents = _entradas(b["stems"])
    if not ents:
        raise sv.ErroServico("No audio tracks found in the stems.", 422)
    extra = max(0, len(ents) - MAX_FAIXAS)
    ents = ents[:MAX_FAIXAS]
    rot = _rotulos([n for n, _ in ents])
    feitos = list(_pool.map(lambda e: _processa(b["stems"], e[1]), ents))
    lista = []
    for (nome, _), r, (picos, mp3) in zip(ents, rot, feitos):
        lista.append({"n": r, "arq": nome, "p": picos, "cheio": r.lower() in CHEIO, "mp3": mp3})
    lista.sort(key=lambda x: (x["cheio"], x["n"].lower()))
    res = {"faixas": lista, "extra": extra, "fonte": os.path.basename(b["stems"])}
    with _lock:
        _cache[bid] = res
        while len(_cache) > 3:
            _cache.popitem(last=False)
    return res


def faixas_publico(bid):
    r = faixas(bid)
    return {"faixas": [{"i": i, "n": t["n"], "arq": t["arq"], "p": t["p"], "cheio": t["cheio"]} for i, t in enumerate(r["faixas"])],
            "extra": r["extra"], "fonte": r["fonte"]}


def mp3(bid, i):
    return faixas(bid)["faixas"][i]["mp3"]


# ---------- referências para comparar ----------
_refs = OrderedDict()


def ref_onece(file_id):
    k = int(file_id)
    with _lock:
        if k in _refs:
            return _refs[k]
    data = ff(sv.onece_audio(k), "-vn", "-b:a", "128k", "-f", "mp3")
    with _lock:
        _refs[k] = data
        while len(_refs) > 4:
            _refs.popitem(last=False)
    return data


def refs(bid):
    import nomes
    b = bib.beats().get(bid)
    if not b:
        raise sv.ErroServico("This beat is no longer in the PC folders.", 404)
    out = []
    if sv.contas.ler("samply"):
        try:
            ligado = {fid for fid, e in nomes.estado().items() if e.get("local") == bid}
            dec = bib.decisoes()
            ent = [nomes.entrada(b)]
            melhor = None
            for f in sv.samply_catalogo():
                r = (dec.get("samply:" + f["fid"]) or {}).get("r")
                # a referência do beat não pode ser uma música com voz feita nele
                if r in ("musica", "nada") or (f["fid"] not in ligado and r != "mesmo" and bib.tem_voz(f["nome"])):
                    continue
                s = 1.0 if f["fid"] in ligado else (nomes.candidatos(f["nome"], ent, 1) or [{"score": 0}])[0]["score"]
                if s >= 0.75 and (not melhor or s > melhor[0]):
                    melhor = (s, f)
            if melhor:
                f = melhor[1]
                out.append({"tipo": "samply", "rotulo": "Samply", "nome": f["nome"], "projeto": f["projeto"],
                            "url": f"/api/samply/ouvir?pid={f['pid']}&fid={f['fid']}"})
        except sv.ErroServico as e:
            out.append({"tipo": "samply", "erro": str(e)})
    if sv.contas.ler("onece"):
        o = na_1ce(b, _indice_1ce())
        if o and o.get("audio"):
            out.append({"tipo": "onece", "rotulo": "1CE", "nome": o["titulo"], "url": f"/api/ref/onece?f={int(o['audio'])}"})
    if b["audio"]:
        out.append({"tipo": "pc", "rotulo": "PC render (not sure)" if b.get("incerto") else "PC render",
                    "nome": os.path.basename(b["audio"]), "url": f"/audio?id={bid}"})
    return out


# ---------- envio para a 1CE ----------
LIM_ENTRADAS, LIM_ABERTO, LIM_ENTRADA, LIM_RAZAO = 200, 2 * 1024 * MB, 1024 * MB, 1000


def empacotar(src):
    """Zip leve como o do Ron: cada faixa guardada sem compressão se ela comprimir demais (zip-bomb), senão deflate nível 1."""
    saida = io.BytesIO()
    orig = None if os.path.isdir(src) else zipfile.ZipFile(src)
    try:
        _empacota(src, orig, saida)
    finally:
        if orig:
            orig.close()
    data = saida.getvalue()
    if len(data) > sv.LIMITE_STEMS:
        raise sv.ErroServico(f"The stems zip is {len(data) // MB} MB; 1CE accepts up to {sv.LIMITE_STEMS // MB} MB.", 413)
    for i in zipfile.ZipFile(io.BytesIO(data)).infolist():
        if i.file_size / max(1, i.compress_size) > LIM_RAZAO:
            raise sv.ErroServico("One track compresses too much and 1CE would reject the zip.", 413)
    return data


def _ler(caminho):
    with open(caminho, "rb") as f:
        return f.read()


def _empacota(src, orig, saida):
    with zipfile.ZipFile(saida, "w") as z:
        if orig is None:
            itens = [(f, lambda f=f: _ler(os.path.join(src, f))) for f in sorted(os.listdir(src))
                     if f.lower().endswith(AUD) and os.path.isfile(os.path.join(src, f))]
        else:
            itens = [(i.filename, lambda i=i: orig.read(i)) for i in orig.infolist()
                     if not i.is_dir() and "__MACOSX" not in i.filename and not os.path.basename(i.filename).startswith("._")]
        if len(itens) > LIM_ENTRADAS:
            raise sv.ErroServico(f"The stems have {len(itens)} files; 1CE accepts up to {LIM_ENTRADAS}.", 413)
        total = 0
        for nome, ler in itens:
            d = ler()
            total += len(d)
            if len(d) > LIM_ENTRADA or total > LIM_ABERTO:
                raise sv.ErroServico("The stems are over the unzipped size 1CE accepts (2 GB, 1 GB per track).", 413)
            t = zipfile.ZipFile(io.BytesIO(), "w", zipfile.ZIP_DEFLATED, compresslevel=1)
            t.writestr("a", d)
            packed = t.infolist()[0].compress_size
            t.close()
            guardar = packed == 0 or len(d) / packed > 900
            z.writestr(nome, d, zipfile.ZIP_STORED if guardar else zipfile.ZIP_DEFLATED, compresslevel=1)


JOBS = {}


def enviar(bid):
    b = bib.beats().get(bid)
    if not b or not b.get("stems"):
        raise ValueError("This beat has no stems on this PC.")
    sv.chave("onece")
    with _lock:
        if JOBS.get(bid, {}).get("ativo"):
            return JOBS[bid]
        JOBS[bid] = {"ativo": True, "fase": "Preparing the zip", "erro": None, "feito": None}
    threading.Thread(target=_enviar, args=(bid, b), daemon=True).start()
    return JOBS[bid]


def _fase(bid, txt):
    JOBS[bid]["fase"] = txt


def _enviar(bid, b):
    try:
        idx = _indice_1ce()
        if idx is None:
            raise sv.ErroServico("1CE did not answer, so the app cannot check if the beat is already there. Try again.", 503)
        alvo = na_1ce(b, idx)
        if not alvo and bloqueio(b):
            raise sv.ErroServico(bloqueio(b), 409)
        if alvo and alvo["stems"]:
            # a 1CE não troca stems por aqui: recusaria depois do upload inteiro
            raise sv.ErroServico("This beat already has stems on 1CE. Nothing was uploaded.", 409)
        data = empacotar(b["stems"])
        audio_id = None
        if not alvo:
            a = b.get("audio")
            ext = os.path.splitext(a or "")[1].lower()
            if not a or ext not in (".wav", ".mp3"):
                raise sv.ErroServico("The beat is not on 1CE yet and has no WAV/MP3 render on this PC to create it.", 422)
            if os.path.getsize(a) > sv.LIMITE_AUDIO:
                raise sv.ErroServico("The PC render is over 150 MB.", 413)
            _fase(bid, "Uploading the audio")
            with open(a, "rb") as f:
                audio_id = sv.onece_enviar("audio", b["nome"] + ext, f.read())
        _fase(bid, f"Uploading the stems ({len(data) // MB} MB)")
        stems_id = sv.onece_enviar("stems", b["nome"] + " stems.zip", data)
        _fase(bid, "Linking to the beat")
        if alvo:
            sv.onece_anexar_stems(alvo["id"], stems_id)
            beat_id, novo = alvo["id"], False
        else:
            r = sv.onece_criar_beat(b["nome"], audio_id, stems_id)
            beat_id, novo = r["id"], not r.get("reused")
        _fase(bid, "Checking on 1CE")
        agora = [x for x in sv.onece_beats(fresco=True) if str(x["id"]) == str(beat_id)]
        if not agora or str(agora[0].get("stems_file_id")) != str(stems_id):
            raise sv.ErroServico("1CE did not confirm the stems on the beat. Check your library.", 502)
        feito = {"beat": beat_id, "titulo": agora[0].get("title"), "novo": novo, "quando": int(time.time())}
        if novo:
            # a 1CE já tinha só a música com voz deste beat: liga a música ao beat novo (sem mexer nos stems dela)
            import musica
            ligou, aviso = musica.ligar_por_nome([b["nome"], *(b.get("renders") or [])], beat_id)
            if ligou:
                feito["musica"] = ligou
            if aviso:
                feito["aviso"] = aviso
        with _vlock:
            d = bib.ler_json(ENVIOS, {})
            d[bid] = feito
            bib.gravar_json(ENVIOS, d)
        JOBS[bid].update(ativo=False, fase="Pronto", feito=feito)
    except (sv.ErroServico, OSError, zipfile.BadZipFile) as e:
        JOBS[bid].update(ativo=False, fase="Failed", erro=str(e)[:300])
    except Exception as e:  # nunca deixa o envio "preso" como ativo
        JOBS[bid].update(ativo=False, fase="Failed", erro=f"Unexpected error: {str(e)[:200]}")
