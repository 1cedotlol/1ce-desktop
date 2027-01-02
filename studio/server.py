# 1CE Studio local. Lê as pastas de beats escolhidas em Ajustes e a pasta Projects do export. Posts, modelos e ajustes de tela
# ficam na janela do app, com uma cópia em "dados/tela.json" (rota /api/tela) para o dia em que a janela perder os dela.
# Fotos e vídeos enviados no editor ficam só neste PC, na pasta "midia". Chaves do Samply/1CE ficam
# cifradas pelo Windows em "dados" e nunca voltam para o navegador.
import hashlib, hmac, json, os, re, sys, mimetypes, urllib.parse, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)  # roda com python -I, que não põe a pasta do script no caminho

import biblioteca as bib
import acervo, contas, encerra, gdrive, gdrive_conta, guarda, ig_conta, migracao, musica, nomes, pitch, pitch_email, sessao, stems
import servicos as sv

PORT = int(os.environ.get("STUDIO_PORT", "8795"))  # 8787 continua sendo a prévia do James
STATIC = {".webp": "image/webp", ".png": "image/png", ".woff2": "font/woff2", ".ttf": "font/ttf"}
MEDIA = {".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".png": "image/png", ".webp": "image/webp", ".gif": "image/gif",
         ".mp4": "video/mp4", ".m4v": "video/mp4", ".mov": "video/mp4", ".webm": "video/webm"}
MIDIA = os.environ.get("STUDIO_MIDIA") or os.path.join(HERE, "midia")
# Quando o 1CE Desktop abre o Studio, ele passa uma senha só dele para saber que este servidor é o seu.
TOKEN = os.environ.get("STUDIO_TOKEN", "")
MAXUP = 2 * 1024 ** 3
MAXJSON = 1024 * 1024
TELA = os.path.join(bib.DADOS, "tela.json")
MAXTELA = 16 * 1024 * 1024
TELA_RE = re.compile(r"^studio-[A-Za-z0-9_-]{1,80}$")
HOSTS = {f"localhost:{PORT}", f"127.0.0.1:{PORT}"}
ORIGENS = {f"http://{h}" for h in HOSTS}
MIDIA_RE = re.compile(r"^/midia/([0-9a-f]{16}\.[a-z0-9]{2,4})$")
STEMS_RE = re.compile(r"^/api/stems/([0-9a-f]{10})/(faixas|refs|enviar|voto|a/(\d{1,3}))$")
CONTA_RE = re.compile(r"^/api/contas/(samply|onece|traktrain|drive)(/sair)?$")
TAG_RE = re.compile(r"^@?[\w.]{2,40}$")
PITCH_RE = re.compile(r"^/api/pitch/(contato|arquivar|modelos|link|abrir|envio|loop|ig/(?:importar|conectar|reabrir|cancelar)"
                      r"|email/(?:conectar|reabrir|cancelar|desconectar|revisar|enviar|repetir))$")


def _config_publica():
    c = bib.config()
    auto = not c.get("tags")
    return {"pastas": [{"caminho": p, "existe": os.path.isdir(p)} for p in c["pastas"]], "drive": gdrive.publico(),
            "tags": bib.tags(), "tags_auto": auto, "ffmpeg": bool(stems.FF)}


def _contas():
    """Contas (1CE por login ou chave, Samply por chave) e o Google Drive: pastas do Google Drive para computador
    e/ou arquivos escolhidos pela conta 1CE ("nuvem"). Nada de chave ou token aqui."""
    d, nuvem = gdrive.resumo(), gdrive_conta.resumo()
    r = contas.resumo()
    if sessao.ULTIMO["st"] == "expirou" and not r["onece"]["conectado"]:
        r["onece"] = {**r["onece"], "aviso": sessao.ULTIMO["msg"]}
    return {**r, "drive": {**d, "nuvem": nuvem, "conectado": d["conectado"] or bool(nuvem.get("conectado"))}}


def _salvar_config(body):
    c = bib.config()
    if "pastas" in body:
        pastas, vistos = [], set()
        for p in body["pastas"] or []:
            p = os.path.normpath(str(p).strip().strip('"'))
            if not os.path.isabs(p):
                raise ValueError(f"Use the full folder path (e.g. D:\\beats): {p}")
            if not os.path.isdir(p):
                raise ValueError(f"Folder not found: {p}.")
            if os.path.normcase(p) not in vistos:
                vistos.add(os.path.normcase(p))
                pastas.append(p)
        c["pastas"] = pastas
    if "tags" in body:
        tags = []
        for t in body["tags"] or []:
            t = str(t).strip()
            if not t:
                continue
            if not TAG_RE.match(t):
                raise ValueError(f"Invalid tag: {t} (use something like @yourname).")
            t = "@" + t.lstrip("@")
            if t.lower() not in {x.lower() for x in tags}:
                tags.append(t)
        c["tags"] = tags
    bib.salvar_config(c)
    bib.beats(force=True)
    return _config_publica()


def _conectar(svc, body):
    chave = str(body.get("chave") or "").strip()
    if not chave or len(chave) > 4096 or any(ch.isspace() for ch in chave):
        raise ValueError("Paste the whole key, with no spaces.")
    try:
        info = {"samply": sv.samply_testar, "onece": sv.onece_testar, "traktrain": sv.traktrain_testar}[svc](chave)
    except sv.ErroServico as e:
        if e.code == 401:
            raise ValueError(f"{contas.SERVICOS[svc]} rejected this key. Check that you copied it right.")
        raise
    if svc == "onece" and sessao.ativa():
        sessao.sair()  # a chave substitui o login: a sessão deste PC é revogada na 1CE
        gdrive_conta.esquecer_cache()
    contas.salvar(svc, chave, info)
    if svc == "onece":
        sv.onece_esquecer()
        pitch.esquecer()
        ig_conta.cancelar()
        pitch_email.cancelar()
    return _contas()


def _tela_ok(d):
    return isinstance(d.get("itens"), dict) and isinstance(d.get("n"), int)


def _salvar_tela(body):
    """A cópia do que a janela guarda. `n` cresce a cada cópia: a janela com um `n` menor perdeu gravações."""
    itens, n = body.get("itens"), body.get("n")
    if not isinstance(itens, dict) or type(n) is not int or n < 0 \
            or not all(TELA_RE.match(k) and isinstance(v, str) for k, v in itens.items()):
        raise ValueError("Invalid request.")
    if guarda.ler(TELA, {}, _tela_ok).get("itens") != itens:
        guarda.gravar(TELA, {"n": n, "itens": itens})
    return {"ok": True}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def send(self, code, body, ctype="application/json; charset=utf-8", extra=None):
        if isinstance(body, (dict, list)):
            body = json.dumps(body, ensure_ascii=False).encode()
        elif isinstance(body, str):
            body = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("X-Content-Type-Options", "nosniff")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def host_ok(self):
        if (self.headers.get("Host") or "").lower() in HOSTS:
            return True
        self.send(421, {"erro": "Open the app through localhost."})
        return False

    def corpo(self, limite=MAXJSON):
        try:
            n = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            n = 0
        if n > limite:
            raise ValueError("Request too large.")
        raw = self.rfile.read(n) if n > 0 else b""
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            raise ValueError("Invalid request.")
        if not isinstance(body, dict):
            raise ValueError("Invalid request.")
        return body

    def protegido(self, fn):
        try:
            return fn()
        except sv.ErroServico as e:
            return self.send(e.code if 400 <= e.code < 600 else 502,
                             {"erro": str(e), **({"codigo": e.codigo} if e.codigo else {})})
        except ValueError as e:
            return self.send(400, {"erro": str(e)})
        except (ConnectionError, BrokenPipeError):
            return None
        except Exception as e:
            return self.send(500, {"erro": f"App error: {str(e)[:200]}"})

    def app_autorizado(self):
        dado = (self.headers.get("X-Studio-Token") or "").encode()
        return bool(TOKEN) and hmac.compare_digest(dado, TOKEN.encode())

    def app_post(self, path):
        """Os POSTs do app nativo. Um navegador sempre manda Origin, então um pedido com Origin não é do app."""
        if self.headers.get("Origin") is not None or not self.app_autorizado():
            return self.send(403, {"erro": "Forbidden."})
        sem_cache = {"Cache-Control": "no-store"}
        if path == "/api/app/pitch-contato":
            return self.send(200, pitch.contato_do_app(self.corpo().get("contato")), extra=sem_cache)
        if path == "/api/app/pitch-link":
            return self.send(200, pitch.link_do_app(self.corpo()), extra=sem_cache)
        if path == "/api/app/encerrar":
            return self.send(200, {"motivos": encerra.encerrar()}, extra=sem_cache)
        return self.send(404, {"erro": "not found"})

    def app_interno(self, path, q):
        """Rotas só do app nativo (o processo Rust do 1CE Desktop), com a chave local X-Studio-Token.
        Servem os pedidos de export do Claude/ChatGPT: o token de acesso da sessão 1CE (o refresh fica
        aqui, ele gira e vale uma vez só) e a lista de projetos deste PC."""
        if not self.app_autorizado():
            return self.send(403, {"erro": "Forbidden."})
        sem_cache = {"Cache-Control": "no-store"}
        if path == "/api/app/acesso":
            if not sessao.ativa():
                return self.send(409, {"erro": "Sign in with 1CE in Settings."}, extra=sem_cache)
            antigo = self.headers.get("X-Studio-Antigo") or None
            if antigo and not sessao.TOK_A.match(antigo):
                antigo = None
            email = str(contas.info("onece").get("email") or "").strip().lower()
            conta = hashlib.sha256(email.encode()).hexdigest()[:16] if email else "sessao"
            return self.send(200, {"token": sessao.token(antigo), "conta": conta, "api": sv.ONECE}, extra=sem_cache)
        if path == "/api/app/projetos":
            return self.send(200, {"projetos": bib.projetos_app(q.get("rescan") == "1")}, extra=sem_cache)
        if path == "/api/app/trabalho":
            return self.send(200, {"motivos": encerra.trabalho()}, extra=sem_cache)
        return self.send(404, {"erro": "not found"})

    def gravando(self, path, fn):
        """Os pedidos que gravam algo: o app só fecha o Studio para atualizar quando nenhum está em andamento."""
        with encerra.pedido(path) as aceito:
            if not aceito:
                return self.send(503, {"erro": "1CE Desktop is about to update. Try again after it reopens."})
            return fn()

    # ---------- GET ----------
    def do_GET(self):
        if not self.host_ok():
            return
        u = urllib.parse.urlparse(self.path)
        q = {k: v[0] for k, v in urllib.parse.parse_qs(u.query).items()}
        if u.path == "/callback":  # o login da 1CE no navegador termina aqui
            return self.gravando(u.path, lambda: self.protegido(lambda: self.get(u.path, q)))
        self.protegido(lambda: self.get(u.path, q))

    def get(self, path, q):
        if path == "/api/ping":
            return self.send(200, {"app": self.app_autorizado()})
        if path.startswith("/api/app/"):
            return self.app_interno(path, q)
        if path == "/":
            with open(os.path.join(HERE, "index.html"), "rb") as f:
                return self.send(200, f.read(), "text/html; charset=utf-8", {"Cache-Control": "no-store"})
        if path == "/1ce-logo.png":
            with open(os.path.join(HERE, "1ce-logo.png"), "rb") as f:
                return self.send(200, f.read(), "image/png")
        if path.startswith("/static/"):
            base = os.path.join(HERE, "static")
            p = os.path.normpath(os.path.join(base, urllib.parse.unquote(path[8:])))
            ext = os.path.splitext(p)[1].lower()
            if p.startswith(base + os.sep) and ext in STATIC and os.path.isfile(p):
                with open(p, "rb") as f:
                    return self.send(200, f.read(), STATIC[ext], {"Cache-Control": "max-age=86400"})
            return self.send(404, {"erro": "not found"})
        m = MIDIA_RE.match(path)
        if m:
            p = os.path.join(MIDIA, m.group(1))
            ext = os.path.splitext(p)[1]
            if ext in MEDIA and os.path.isfile(p):
                return self.stream(p, MEDIA[ext])
            return self.send(404, {"erro": "not found"})
        if path == "/audio":
            if q.get("r"):
                # outro render da mesma pasta (a música com voz ou a versão em dúvida); só nomes que o app achou nela
                p = bib.render_de(q.get("id", ""), q["r"])
                if not p:
                    return self.send(404, {"erro": "no audio"})
                return self.stream(p)
            b = bib.beats().get(q.get("id", ""))
            if not b or not b["audio"] or not os.path.isfile(b["audio"]):
                return self.send(404, {"erro": "no audio"})
            return self.stream(b["audio"])
        if path == "/api/beats":
            bs = bib.beats(q.get("rescan") == "1")
            return self.send(200, {"beats": [bib.publico(b) for b in bs.values()], "musicas_pendentes": musica.pendentes()})
        if path == "/api/musicas":
            return self.send(200, musica.fila())
        if path == "/api/acervo":
            # salvo=1: a última lista guardada no disco, na hora e sem rede; sem ele, lê tudo de novo
            return self.send(200, acervo.salva() if q.get("salvo") == "1" else acervo.lista())
        if path == "/api/acervo/stems":
            return self.send(200, acervo.checagem())  # só da memória: a tela pergunta enquanto os projetos são conferidos
        if path == "/api/acervo/ouvir":
            rng = self.headers.get("Range")
            rng = rng if rng and re.fullmatch(r"bytes=\d*-\d*", rng) else None
            if q.get("o"):
                if not str(q["o"]).isdigit():
                    raise ValueError("Invalid audio id.")
                return self.repassa(sv.onece_audio_stream(int(q["o"]), rng), q.get("n"))
            if q.get("gd"):
                return self.repassa(gdrive_conta.abrir(q["gd"], rng), q.get("n"))
            return self.repassa(sv.samply_audio_stream(q.get("pid", ""), q.get("fid", ""), rng), q.get("n"))
        if path == "/callback":
            # volta do login da 1CE no navegador do sistema; o código sai da barra de endereço com o redirecionamento
            ok = sessao.callback(q)
            if ok:
                ig_conta.cancelar()  # uma janela do Instagram ou do Gmail aberta era da conta anterior
                pitch_email.cancelar()
                pitch.importar({"agora": True})  # os contatos recentes já aparecem; conta sem Instagram só fica com o aviso
            self.send_response(303)
            self.send_header("Location", "/entrou?r=" + ("ok" if ok else "erro"))
            self.send_header("Content-Length", "0")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            return self.end_headers()
        if path == "/entrou":
            ok = q.get("r") == "ok" and sessao.ativa()
            return self.send(200, sessao.pagina(ok, sessao.ULTIMO["msg"] if not ok else None), "text/html; charset=utf-8",
                             {"Cache-Control": "no-store", "Referrer-Policy": "no-referrer"})
        if path == "/instagram":
            # volta da autorização do Instagram: só um resultado, que também sai da barra de endereço
            r = ig_conta.callback(q)
            if r and r.get("mensagens") and sessao.ativa():
                pitch.importar({"agora": True})
            self.send_response(303)
            self.send_header("Location", "/conectou" + ("" if r else "?r=velha"))
            self.send_header("Content-Length", "0")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            return self.end_headers()
        if path == "/conectou":
            return self.send(200, ig_conta.pagina(q.get("r") == "velha"), "text/html; charset=utf-8",
                             {"Cache-Control": "no-store", "Referrer-Policy": "no-referrer"})
        if path == "/api/onece/entrar":
            return self.send(200, sessao.publico())
        if path == "/api/gdrive/fluxo":
            return self.send(200, gdrive_conta.fluxo())
        if path == "/api/gdrive/arquivos":
            st = gdrive_conta.status(q.get("fresco") == "1")
            return self.send(200, {"status": st, "arquivos": gdrive_conta.arquivos(q.get("fresco") == "1") if st["conectado"] else []})
        if path == "/api/contas":
            return self.send(200, _contas())
        if path == "/api/drive":
            return self.send(200, {"locais": gdrive.achar(), "pastas": gdrive.publico()})
        if path == "/api/config":
            return self.send(200, _config_publica())
        if path == "/api/tela":
            return self.send(200, guarda.ler(TELA, {"n": 0, "itens": {}}, _tela_ok), extra={"Cache-Control": "no-store"})
        if path == "/api/samply/projetos":
            return self.send(200, {"projetos": sv.samply_projetos()})
        if path == "/api/nomes":
            if q.get("fresco") == "1":
                sv.samply_faixas(q.get("pid", ""), fresco=True)
            return self.send(200, nomes.lista(q.get("pid", "")))
        if path == "/api/nomes/sugestao":
            return self.send(200, nomes.sugestao_para(q.get("nome", ""), q.get("local")))
        if path == "/api/samply/ouvir":
            url = sv.samply_link(q.get("pid", ""), q.get("fid", ""))
            self.send_response(302)
            self.send_header("Location", url)
            self.send_header("Content-Length", "0")
            self.send_header("Cache-Control", "no-store")
            return self.end_headers()
        if path == "/api/stems":
            if q.get("rescan") == "1":
                bib.beats(force=True)
            return self.send(200, stems.fila())
        if path == "/api/ref/onece":
            return self.ranged(stems.ref_onece(int(q.get("f", "0"))), "audio/mpeg")
        if path == "/api/migrar/status":
            return self.send(200, migracao.status())
        if path == "/api/pitch":
            return self.send(200, pitch.estado())
        if path == "/api/pitch/itens":
            return self.send(200, pitch.itens(q.get("fresco") == "1"))
        if path in ("/api/pitch/capa", "/api/pitch/foto"):
            b, tipo = pitch.capa(q.get("f", "")) if path.endswith("capa") else pitch.foto(q.get("p", ""))
            return self.send(200, b, tipo, {"Cache-Control": "private, max-age=604800"})
        if path == "/api/pitch/fotos":
            return self.send(200, pitch.fotos(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/aberturas":
            return self.send(200, pitch.aberturas(q.get("fresco") == "1"))
        # conversas do Instagram: só leitura, nada fica guardado neste PC
        if path == "/api/pitch/ig":
            return self.send(200, pitch.ig_status(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/ig/fluxo":
            return self.send(200, ig_conta.fluxo(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/ig/importar":
            return self.send(200, pitch.importar_estado(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/ig/conversas":
            return self.send(200, pitch.ig_conversas(q.get("after", "")), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/ig/conversa":
            return self.send(200, pitch.ig_conversa(q.get("id", "")), extra={"Cache-Control": "no-store"})
        # beats por e-mail, do Gmail do usuário: quem envia é a 1CE, e nada fica guardado neste PC
        if path == "/api/pitch/email":
            return self.send(200, pitch_email.estado(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/email/fluxo":
            return self.send(200, pitch_email.fluxo(), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/email/envio":
            return self.send(200, pitch_email.envio(q.get("id", "")), extra={"Cache-Control": "no-store"})
        if path == "/api/pitch/email/envios":
            return self.send(200, pitch_email.envios(), extra={"Cache-Control": "no-store"})
        m = STEMS_RE.match(path)
        if m:
            bid, acao = m.group(1), m.group(2)
            if acao == "faixas":
                return self.send(200, stems.faixas_publico(bid))
            if acao == "refs":
                return self.send(200, {"refs": stems.refs(bid)})
            if acao == "enviar":
                return self.send(200, stems.JOBS.get(bid) or {"ativo": False})
            if m.group(3):
                fx = stems.faixas(bid)["faixas"]
                i = int(m.group(3))
                if i >= len(fx):
                    return self.send(404, {"erro": "track not found"})
                return self.ranged(fx[i]["mp3"], "audio/mpeg")
        return self.send(404, {"erro": "not found"})

    # ---------- POST ----------
    def do_POST(self):
        if not self.host_ok():
            return
        path = urllib.parse.urlparse(self.path).path
        if path.startswith("/api/app/"):
            return self.protegido(lambda: self.app_post(path))
        if self.headers.get("Origin") not in ORIGENS:
            return self.send(403, {"erro": "origin not allowed"})
        if path == "/api/midia":
            return self.gravando(path, self.midia)
        self.gravando(path, lambda: self.protegido(lambda: self.post(path)))

    def post(self, path):
        if path == "/api/tela":
            return self.send(200, _salvar_tela(self.corpo(MAXTELA)))
        body = self.corpo()
        if path == "/api/tela/voltou":  # a janela estava sem os dados dela e voltou desta cópia
            guarda.avisar("screen", "restored", os.path.join(bib.DADOS, "avisos"))
            return self.send(200, {"ok": True})
        m = CONTA_RE.match(path)
        if m:
            svc = m.group(1)
            if svc == "drive":
                # tirar o Drive esquece as pastas no app e desliga os arquivos escolhidos pela 1CE; nada muda no Drive
                if not m.group(2) and not isinstance(body.get("pastas"), list):
                    raise ValueError("Pick a Google Drive folder.")
                if m.group(2):
                    gdrive_conta.desconectar()
                gdrive.salvar([] if m.group(2) else body["pastas"])
                acervo.esquecer("drive" if m.group(2) else None)
                return self.send(200, _contas())
            if m.group(2):
                if svc == "onece" and sessao.ativa():
                    sessao.sair()
                else:
                    contas.esquecer(svc)
                if svc == "traktrain":
                    sv.traktrain_esquecer()
                if svc == "onece":
                    sv.onece_esquecer()
                    pitch.esquecer()
                    ig_conta.cancelar()
                    pitch_email.cancelar()
                    gdrive_conta.esquecer_cache()
                return self.send(200, _contas())
            return self.send(200, _conectar(svc, body))
        if path == "/api/onece/entrar":
            return self.send(200, sessao.iniciar(PORT))
        if path == "/api/onece/cancelar":
            return self.send(200, sessao.cancelar())
        if path == "/api/gdrive/escolher":
            return self.send(200, gdrive_conta.escolher())
        if path == "/api/gdrive/reabrir":
            return self.send(200, gdrive_conta.reabrir())
        if path == "/api/gdrive/cancelar":
            return self.send(200, gdrive_conta.cancelar())
        if path == "/api/gdrive/esquecer":
            gdrive_conta.esquecer(body.get("id"))
            acervo.esquecer("drive", str(body.get("id")))
            return self.send(200, {"ok": True})
        if path == "/api/gdrive/desconectar":
            gdrive_conta.desconectar()
            acervo.esquecer("drive")
            return self.send(200, _contas())
        if path == "/api/drive/baixar":
            gdrive.abrir_download()
            return self.send(200, {"ok": True})
        if path == "/api/config":
            return self.send(200, _salvar_config(body))
        if path == "/api/nomes/aplicar":
            r = nomes.aplicar(str(body.get("pid", "")), str(body.get("fid", "")), str(body.get("atual", "")),
                              str(body.get("novo", "")), body.get("local") or None,
                              bool(body.get("samply")), bool(body.get("pc")))
            return self.send(200, r)
        if path == "/api/nomes/marcar":
            nomes.marcar(str(body["fid"]), bool(body.get("ok")), body.get("nome"),
                         body.get("local") if "local" in body else None)
            return self.send(200, {"ok": True})
        if path == "/api/nomes/ligar":
            nomes.ligar(str(body["fid"]), body.get("local") or "")
            return self.send(200, {"ok": True})
        if path == "/api/musicas/decidir":
            r = body.get("r")
            extras = body.get("extras") or []
            if not isinstance(extras, list):
                raise ValueError("Invalid request.")
            out = musica.decidir(str(body.get("chave") or ""), r if r is None else str(r),  # None = desfazer
                                 body.get("base") or None, body.get("artista"), body.get("nome"),
                                 body.get("confirmar") is True, [str(x) for x in extras])
            return self.send(200, {"resposta": out, "pendentes": musica.pendentes()})
        if path == "/api/migrar/plano":
            fonte = str(body.get("fonte") or "samply")
            pids = [str(p) for p in body.get("pids") or []]
            if not pids:
                raise ValueError("Choose at least one folder." if fonte in migracao.PASTAS else "Choose at least one project.")
            return self.send(200, migracao.plano(fonte, pids))
        if path == "/api/migrar":
            if body.get("confirmar") is not True:
                raise ValueError("Confirm the migration first.")
            itens = [{"pid": str(i.get("pid") or ""), "fid": str(i["fid"])} for i in body.get("itens") or []]
            return self.send(200, migracao.iniciar(str(body.get("fonte") or "samply"), itens))
        if path == "/api/migrar/parar":
            return self.send(200, migracao.parar())
        m = PITCH_RE.match(path)
        if m:
            # Pitch: contatos de DM e links da 1CE (pitch.py); o app não manda nada no Instagram sozinho.
            # Por e-mail (pitch_email.py), só sai o que a pessoa revisou e mandou enviar
            fn = {"contato": pitch.salvar_contato, "arquivar": pitch.arquivar, "modelos": pitch.modelos,
                  "link": pitch.criar_link, "abrir": pitch.abrir, "envio": pitch.marcar, "loop": pitch.marcar_loop,
                  "ig/importar": pitch.importar, "ig/conectar": lambda b: ig_conta.conectar(PORT),
                  "ig/reabrir": lambda b: ig_conta.reabrir(PORT), "ig/cancelar": lambda b: ig_conta.cancelar(),
                  "email/conectar": pitch_email.conectar, "email/reabrir": lambda b: pitch_email.reabrir(),
                  "email/cancelar": lambda b: pitch_email.cancelar(), "email/desconectar": lambda b: pitch_email.desconectar(),
                  "email/revisar": pitch_email.revisar, "email/enviar": pitch_email.enviar,
                  "email/repetir": pitch_email.repetir}[m.group(1)]
            return self.send(200, fn(body))
        m = STEMS_RE.match(path)
        if m and m.group(2) == "voto":
            v = body.get("v")
            return self.send(200, {"voto": stems.votar(m.group(1), v if v in ("ok", "no") else None)})
        if m and m.group(2) == "enviar":
            if body.get("confirmar") is not True:
                raise ValueError("Confirm the upload first.")
            return self.send(200, stems.enviar(m.group(1)))
        return self.send(404, {"erro": "not found"})

    def midia(self):
        # recebe uma foto ou vídeo do editor e guarda com nome pelo conteúdo (o mesmo arquivo não duplica)
        nome = urllib.parse.unquote(self.headers.get("X-Nome", ""))
        ext = os.path.splitext(nome)[1].lower()
        try:
            n = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            n = 0
        if ext not in MEDIA or n <= 0 or n > MAXUP:
            return self.send(400, {"erro": "file not accepted"})
        os.makedirs(MIDIA, exist_ok=True)
        h = hashlib.sha1()
        tmp = os.path.join(MIDIA, f".envio-{threading.get_ident()}-{time.time_ns()}")
        left = n
        try:
            with open(tmp, "wb") as f:
                while left > 0:
                    chunk = self.rfile.read(min(1 << 20, left))
                    if not chunk:
                        break
                    h.update(chunk)
                    f.write(chunk)
                    left -= len(chunk)
                f.flush()
                os.fsync(f.fileno())  # o nome vem do conteúdo: um arquivo pela metade ficaria no lugar do bom para sempre
        except OSError:
            left = -1
        if left:
            if os.path.exists(tmp):
                os.remove(tmp)
            return self.send(400, {"erro": "incomplete upload"})
        name = h.hexdigest()[:16] + ext
        dst = os.path.join(MIDIA, name)
        if os.path.exists(dst):
            os.remove(tmp)
        else:
            os.replace(tmp, dst)
        self.send(200, {"url": "/midia/" + name})

    # ---------- áudio ----------
    def repassa(self, r, nome=None):
        """Toca um áudio da 1CE ou de um provedor pela mesma origem do Studio (o player analisa o som)."""
        with r:
            self.send_response(r.status if r.status in (200, 206) else 200)
            self.send_header("Content-Type", acervo.tipo_audio(nome, r.headers.get("Content-Type")))
            for k in ("Content-Length", "Content-Range"):
                if r.headers.get(k):
                    self.send_header(k, r.headers[k])
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.end_headers()
            while True:
                bloco = r.read(256 * 1024)
                if not bloco:
                    break
                self.wfile.write(bloco)

    def ranged(self, body, ctype):
        m = re.match(r"bytes=(\d*)-(\d*)", self.headers.get("Range") or "")
        if not m or not (m[1] or m[2]):
            return self.send(200, body, ctype, {"Accept-Ranges": "bytes", "Cache-Control": "no-store"})
        n = len(body)
        a = int(m[1]) if m[1] else max(0, n - int(m[2]))
        z = min(int(m[2]), n - 1) if m[1] and m[2] else n - 1
        if a > z:
            self.send_response(416)
            self.send_header("Content-Range", f"bytes */{n}")
            return self.end_headers()
        self.send_response(206)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Range", f"bytes {a}-{z}/{n}")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(z - a + 1))
        self.end_headers()
        self.wfile.write(body[a:z + 1])

    def stream(self, path, ctype=None):
        size = os.path.getsize(path)
        ctype = ctype or mimetypes.guess_type(path)[0] or "audio/mpeg"
        rng = self.headers.get("Range")
        start, end = 0, size - 1
        if rng:
            m = re.match(r"bytes=(\d*)-(\d*)", rng)
            if m:
                start = int(m.group(1) or 0)
                end = min(int(m.group(2)), size - 1) if m.group(2) else end
            if start > end:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.end_headers()
                return
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        else:
            self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        with open(path, "rb") as f:
            f.seek(start)
            left = end - start + 1
            try:
                while left > 0:
                    chunk = f.read(min(65536, left))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    left -= len(chunk)
            except (ConnectionResetError, BrokenPipeError, ConnectionAbortedError):
                pass


class Servidor(ThreadingHTTPServer):
    daemon_threads = True
    # no Windows, reaproveitar o endereço deixaria dois Studios ouvindo a mesma porta
    allow_reuse_address = os.name != "nt"


def _vigiar_app():
    """Fecha o Studio junto com o 1CE Desktop que o abriu, mesmo se o app travar."""
    try:
        pid = int(os.environ.get("STUDIO_PARENT_PID") or 0)
    except ValueError:
        pid = 0
    if not pid or os.name != "nt":
        return
    import ctypes
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.restype = ctypes.c_void_p
    k32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    h = k32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
    if not h:
        os._exit(0)

    def esperar():
        k32.WaitForSingleObject(h, 0xFFFFFFFF)
        os._exit(0)

    threading.Thread(target=esperar, daemon=True).start()


if __name__ == "__main__":
    _vigiar_app()
    threading.Thread(target=pitch.aquecer, daemon=True).start()
    print(f"Painel em http://localhost:{PORT}", flush=True)
    Servidor(("127.0.0.1", PORT), H).serve_forever()
