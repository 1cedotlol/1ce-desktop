# Testes da aba Pitch do Studio (studio/pitch.py e as rotas /api/pitch* do server.py).
# Usa uma pasta de dados temporária e uma 1CE falsa em 127.0.0.1: nenhum link real é criado e nenhuma DM é aberta.
# Rodar: python -I tests/studio_pitch_test.py
import glob, json, os, re, shutil, sys, tempfile, threading, time, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="pitch-test-")
B1, B2, SONG = "11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333"
PACK, SUMIU, BLOQ, RUIM = ("44444444-4444-4444-8444-444444444444", "55555555-5555-4555-8555-555555555555",
                           "66666666-6666-4666-8666-666666666666", "77777777-7777-4777-8777-777777777777")
CHAVE = "1ce_test_key"


PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 20


class Falsa1CE(BaseHTTPRequestHandler):
    links = []
    pedidos_link = []  # o corpo de cada pedido de link
    auth = []
    lotes = []  # os pedidos de aberturas recebidos
    ig = (200, {})  # o que a 1CE falsa responde nas conversas do Instagram
    ig_pedidos = []
    ig_conectar = (200, {})  # a resposta do começo da conexão do Instagram
    ig_inicios = []
    packs = {}  # pack -> beats, ou um status de erro
    packs_pedidos = []
    pack_espera = None  # um Event: a 1CE só responde depois dele
    aberturas = None  # None: a 1CE ainda sem a rota (404); int: status de erro; dict: token -> resposta

    def do_POST_aberturas(self, body):
        Falsa1CE.lotes.append(body.get("tokens"))
        a = Falsa1CE.aberturas
        if a is None:
            return self.responde(404, {"error": "Not found"})
        if isinstance(a, int):
            return self.responde(a, {"error": "Too many requests. Wait a minute."})
        links = [a.get(t, {"token": t, "found": False, "active": False, "opens": 0}) for t in body["tokens"]]
        links.append({"token": "x" * 43, "found": True, "active": True, "opens": 99})  # um token que o app não pediu
        self.responde(200, {"links": links})

    def log_message(self, *a):
        pass

    def responde(self, code, body):
        b = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def do_GET(self):
        Falsa1CE.auth.append(self.headers.get("Authorization"))
        if self.path.startswith("/api/instagram/inbox/"):
            Falsa1CE.ig_pedidos.append(self.path[len("/api/instagram/inbox/"):])
            r = Falsa1CE.ig
            return self.responde(*(r(Falsa1CE.ig_pedidos[-1]) if callable(r) else r))
        if self.path.startswith("/api/library/files/pack-tracks/"):
            p = self.path.rsplit("/", 1)[1]
            Falsa1CE.packs_pedidos.append(p)
            if Falsa1CE.pack_espera:
                Falsa1CE.pack_espera.wait(10)
            r = Falsa1CE.packs.get(p, 404)
            if isinstance(r, int):
                return self.responde(r, {"error": "Pack not found"})
            return self.responde(200, {"beats": [{"id": b, "title": "x"} for b in r]})
        if self.path == "/api/library/files/cover/77":
            self.send_response(200)
            self.send_header("Content-Length", str(len(PNG)))
            self.end_headers()
            return self.wfile.write(PNG)
        if self.path == "/api/library/files/items":
            return self.responde(200, {"beats": [
                {"id": B1, "title": "Night Drive", "created_at": "2026-12-01T10:00:00Z", "track_type": "beat", "cover_file_id": 77},
                {"id": B2, "title": "Glass", "created_at": "2026-11-20T10:00:00Z", "track_type": "beat",
                 "cover_style": {"color": "wine", "template": "boss-cd-cristal", "showTitle": True}},
                {"id": SONG, "title": "Glass (vocals)", "created_at": "2026-11-21T10:00:00Z", "track_type": "song", "artist_name": "Ana"},
                {"id": "not-a-uuid", "title": "Broken"}],
                "packs": [{"id": PACK, "title": "Winter Loops", "created_at": "2026-10-01T10:00:00Z", "track_count": 8}],
                "folders": []})
        self.responde(404, {"error": "not found"})

    def do_POST(self):
        Falsa1CE.auth.append(self.headers.get("Authorization"))
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n) or b"{}")
        if self.path == "/api/sharing/links/opens":
            return self.do_POST_aberturas(body)
        if self.path == "/api/desktop/instagram/connect":
            Falsa1CE.ig_inicios.append(body)
            r = Falsa1CE.ig_conectar
            return self.responde(*(r() if callable(r) else r))
        m = re.fullmatch(r"/api/public/share/(beat|pack)/([0-9a-f-]{36})", self.path)
        if not m:
            return self.responde(404, {"error": "not found"})
        item = m.group(2)
        if item == SUMIU:
            return self.responde(404, {"error": "Project not found"})
        if item == BLOQ:
            return self.responde(403, {"error": "forbidden", "code": "desktop_route_forbidden"})
        if item == RUIM:
            return self.responde(200, {"token": "short"})
        Falsa1CE.pedidos_link.append(body)
        token = body.get("token") or ("t%042d" % len(Falsa1CE.links))[:43]
        if (m.group(1), item, token) not in Falsa1CE.links:
            Falsa1CE.links.append((m.group(1), item, token))
        self.responde(200, {"token": token})


def _servidor(handler):
    s = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s


FALSA = _servidor(Falsa1CE)
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_PORT="8899",
                  ONECE_API=f"http://127.0.0.1:{FALSA.server_port}", ONECE_WEB="https://1ce.lol")
sys.path.insert(0, os.path.join(RAIZ, "studio"))
import ig_conta, pitch, server, sessao  # noqa: E402
import servicos as sv  # noqa: E402

# a "chave" da 1CE falsa: o teste nunca lê a chave nem o login guardados neste PC
sv.chave = lambda servico: CHAVE
sessao.ativa = lambda: False
ABERTOS = []
pitch._abrir_no_navegador = ABERTOS.append
STUDIO = server.Servidor(("127.0.0.1", 8899), server.H)
threading.Thread(target=STUDIO.serve_forever, daemon=True).start()
BASE = "http://127.0.0.1:8899"


def apaga_lista():
    """A lista e a cópia dela: só sem as duas o app começa do zero sem aviso (studio/guarda.py)."""
    for p in (pitch.ARQ, pitch.ARQ + ".bak"):
        if os.path.exists(p):
            os.remove(p)


def espera_packs():
    th = pitch._packs["th"]
    if th:
        th.join(10)


def esquece_packs(arquivo=True):
    """Como ao abrir o app de novo; com arquivo=True, como um PC que nunca leu nenhum pack."""
    espera_packs()
    if arquivo and os.path.exists(pitch.ARQ_PACKS):
        os.remove(pitch.ARQ_PACKS)
    pitch._packs.update(v=None, t={}, fila=[], depois=0)


def chama(path, body=None, origem=BASE):
    h = {"Host": "127.0.0.1:8899"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
        if origem:
            h["Origin"] = origem
    try:
        with urlopen(Request(BASE + path, data=data, headers=h, method="POST" if body is not None else "GET")) as r:
            return r.status, json.loads(r.read())
    except HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


class Pitch(unittest.TestCase):
    def setUp(self):
        apaga_lista()
        esquece_packs()
        pitch.esquecer()
        ig_conta.cancelar()
        ig_conta.ULTIMO["r"] = None
        Falsa1CE.links.clear()
        Falsa1CE.pedidos_link.clear()
        Falsa1CE.lotes.clear()
        Falsa1CE.aberturas = None
        Falsa1CE.packs = {}
        Falsa1CE.packs_pedidos.clear()
        Falsa1CE.pack_espera = None
        ABERTOS.clear()

    def novo(self, ig="@Ana.Beats", **extra):
        st, r = chama("/api/pitch/contato", {"ig": ig, "conversa": True, **extra})
        self.assertEqual(st, 200, r)
        return r["contato"]

    def test_lista_vazia_tem_modelos_e_meta_desligada(self):
        st, r = chama("/api/pitch")
        self.assertEqual(st, 200)
        self.assertEqual(r["contatos"], [])
        self.assertEqual(set(r["modelos"]), {"beat", "pack", "loop"})
        self.assertEqual(r["meta"], {"conectado": False})
        self.assertFalse(os.path.exists(pitch.ARQ), "ler não cria arquivo")

    def test_so_entra_quem_ja_conversa(self):
        st, r = chama("/api/pitch/contato", {"ig": "ana"})
        self.assertEqual(st, 400)
        self.assertIn("already talk", r["erro"])

    def test_formas_do_arroba(self):
        for txt in ("@Ana.Beats", "ana.beats", "https://www.instagram.com/ana.beats/?hl=en", "instagram.com/ana.beats",
                    "ig.me/m/ana.beats", "https://www.instagram.com/m/ana.beats"):
            self.assertEqual(pitch.ig_de(txt), "ana.beats", txt)
        for txt in ("https://www.instagram.com/p/Cx123/", "https://evil.example/ana", "ana beats", "a" * 31, "", "@"):
            with self.assertRaises(ValueError, msg=txt):
                pitch.ig_de(txt)

    def test_duplicado_e_arquivo_volta_com_o_mesmo_id(self):
        c = self.novo()
        st, r = chama("/api/pitch/contato", {"ig": "ana.beats", "conversa": True})
        self.assertEqual(st, 400)
        st, _ = chama("/api/pitch/arquivar", {"id": c["id"], "arquivar": True})
        self.assertEqual(st, 200)
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive"})
        self.assertEqual(st, 400, "arquivado não recebe link")
        self.assertEqual(Falsa1CE.links, [])
        c2 = self.novo("ana.beats", nome="Ana")
        self.assertEqual(c2["id"], c["id"])
        self.assertIsNone(c2["arquivado"])
        self.assertEqual(c2["nome"], "Ana")
        self.assertEqual(len(chama("/api/pitch")[1]["contatos"]), 1)

    def test_link_rascunho_reaproveita_e_enviado_muda_etapa(self):
        c = self.novo()
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive"})
        self.assertEqual(st, 200, r)
        e = r["envio"]
        self.assertTrue(r["novo"])
        self.assertRegex(e["url"], r"^https://1ce\.lol/shared/[A-Za-z0-9_-]{43}$")
        self.assertEqual((e["status"], e["canal"]), ("draft", "manual"))
        self.assertEqual(Falsa1CE.auth[-1], "Bearer " + CHAVE)
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive"})
        self.assertEqual((r["envio"]["id"], r["novo"], len(Falsa1CE.links)), (e["id"], False, 1))
        st, r = chama("/api/pitch/abrir", {"contato": c["id"], "envio": e["id"], "mensagem": "Hey\r\n" + e["url"]})
        self.assertEqual((st, r["url"]), (200, "https://ig.me/m/ana.beats"))
        self.assertEqual(ABERTOS, ["https://ig.me/m/ana.beats"])
        st, r = chama("/api/pitch/envio", {"id": e["id"], "acao": "enviado"})
        env = next(x for x in r["envios"] if x["id"] == e["id"])
        self.assertEqual((env["status"], env["mensagem"]), ("sent", "Hey\n" + e["url"]))
        self.assertEqual(r["contatos"][0]["etapa"], "sent")
        st, r = chama("/api/pitch/envio", {"id": e["id"], "acao": "desfazer"})
        self.assertEqual((r["envios"][0]["status"], r["contatos"][0]["etapa"]), ("draft", "new"))
        chama("/api/pitch/envio", {"id": e["id"], "acao": "enviado"})
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive"})
        self.assertTrue(r["novo"], "depois de enviado, mandar de novo cria outro link")
        self.assertEqual(len(Falsa1CE.links), 2)

    def test_etapa_avancada_nao_volta_para_sent(self):
        c = self.novo(etapa="interested")
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "pack", "item": PACK, "titulo": "Winter Loops"})
        _, r = chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": "enviado"})
        self.assertEqual(r["contatos"][0]["etapa"], "interested")
        self.assertEqual(Falsa1CE.links[0][0], "pack")

    def test_descartar_so_rascunho_e_nao_apaga_do_arquivo(self):
        c = self.novo()
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B2, "titulo": "Glass"})
        eid = r["envio"]["id"]
        st, r = chama("/api/pitch/envio", {"id": eid, "acao": "descartar"})
        self.assertEqual((st, r["envios"]), (200, []))
        with open(pitch.ARQ, encoding="utf-8") as f:
            self.assertEqual(json.load(f)["envios"][0]["status"], "discarded")
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B2, "titulo": "Glass"})
        chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": "enviado"})
        st, r = chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": "descartar"})
        self.assertEqual(st, 400)

    def test_erros_da_1ce_nao_criam_envio(self):
        c = self.novo()
        casos = [(SUMIU, 404, "could not find"), (BLOQ, 403, "does not let the desktop app"), (RUIM, 502, "valid link")]
        for item, code, txt in casos:
            st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": item, "titulo": "X"})
            self.assertEqual(st, code, r)
            self.assertIn(txt, r["erro"])
        self.assertEqual(chama("/api/pitch")[1]["envios"], [])
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "song", "item": B1})
        self.assertEqual(st, 400)
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": "../../x"})
        self.assertEqual(st, 400)

    def test_url_da_resposta_usa_sempre_o_site_da_1ce(self):
        velho = sv.onece
        sv.onece = lambda *a, **k: {"url": "https://evil.example/shared/" + "A" * 43}
        try:
            self.assertEqual(pitch._novo_link("beat", B1), "https://1ce.lol/shared/" + "A" * 43)
        finally:
            sv.onece = velho

    def test_itens_da_biblioteca(self):
        st, r = chama("/api/pitch/itens")
        self.assertEqual(st, 200)
        self.assertEqual([b["id"] for b in r["beats"]], [B1, B2, SONG])
        self.assertTrue(r["beats"][2]["song"])
        self.assertEqual(r["beats"][2]["artist"], "Ana")
        self.assertEqual(r["packs"], [{"id": PACK, "title": "Winter Loops", "created_at": "2026-10-01T10:00:00Z", "tracks": 8,
                                       "capa": "https://1ce.lol/share-cards/boss-pack-sai-gira-%s.jpg?v=1" % pitch._cor_auto(PACK + ":0")}])
        self.assertEqual([b["capa"] for b in r["beats"]], [
            "/api/pitch/capa?f=77", "https://1ce.lol/share-cards/boss-cd-cristal-giro-wine.jpg?v=1",
            "https://1ce.lol/share-cards/boss-cd-fosco-plum.jpg?v=1"])
        ruim = {"id": PACK, "owner_id": "2", "cover_file_id": "../x", "cover_style": {"color": "x", "template": "../../a"}}
        self.assertRegex(pitch._capa("pack", ruim), r"^https://1ce\.lol/share-cards/boss-pack-sai-gira-[a-z]+\.jpg\?v=1$")
        with urlopen(BASE + "/api/pitch/capa?f=77") as x:
            self.assertEqual((x.read(), x.headers["Content-Type"]), (PNG, "image/png"))
        self.assertEqual(chama("/api/pitch/capa?f=../items")[0], 400)
        self.assertEqual(chama("/api/pitch/capa?f=78")[0], 404)

    def test_loops_do_produtor(self):
        c = self.novo("loopmaker", tipo="producer")
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [{"item": B1, "titulo": "Night Drive"}, {"item": B1, "titulo": "dup"}]})
        self.assertEqual(st, 200)
        self.assertEqual(r["contato"]["loops"], [{"item": B1, "titulo": "Night Drive", "mandado": False, "mandado_por": None}])
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [{"item": "x"}]})
        self.assertEqual(st, 400)
        st, r = chama("/api/pitch/contato", {"id": c["id"], "tipo": "label"})
        self.assertEqual(st, 400)

    def loops(self, r=None):
        """{beat: mandado_por} do primeiro contato, conferindo que "mandado" diz a mesma coisa."""
        ls = (r or chama("/api/pitch")[1])["contatos"][0]["loops"]
        for x in ls:
            self.assertEqual(x["mandado"], x["mandado_por"] is not None)
        return {x["item"]: x["mandado_por"] for x in ls}

    def dono(self, *itens):
        return self.novo("lp", tipo="producer", loops=[{"item": i, "titulo": "T " + i[:2]} for i in itens])

    def manda(self, c, kind, item, acao="enviado"):
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": kind, "item": item, "titulo": "x"})
        self.assertEqual(st, 200, r)
        st, r = chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": acao})
        self.assertEqual(st, 200, r)
        return r

    def test_loop_mandado_com_o_beat(self):
        c = self.dono(B1, B2)
        st, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "x"})
        self.assertEqual(self.loops(r), {B1: None, B2: None}, "um link ainda não mandado não dá baixa")
        st, r = chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": "enviado"})
        self.assertEqual(self.loops(r), {B1: "beat", B2: None})
        st, r = chama("/api/pitch/envio", {"id": r["envios"][0]["id"], "acao": "desfazer"})
        self.assertEqual(self.loops(r), {B1: None, B2: None})
        self.assertEqual(Falsa1CE.packs_pedidos, [])

    def test_loop_mandado_dentro_de_um_pack(self):
        Falsa1CE.packs = {PACK: [SONG, B1]}
        c = self.dono(B1, B2)
        outro = self.novo("sem.loops")
        self.manda(outro, "pack", SUMIU.replace("5", "8"))
        self.assertEqual(Falsa1CE.packs_pedidos, [], "sem loop pendente não há o que ler")
        r = self.manda(c, "pack", PACK)
        self.assertEqual(self.loops(r), {B1: "pack", B2: None}, "a resposta do clique já traz a baixa")
        for _ in range(3):
            self.loops()
        self.assertEqual(Falsa1CE.packs_pedidos, [PACK], "o mesmo pack não é lido a cada abertura")
        # outro beat do mesmo pack entra na lista depois: já aparece como mandado, sem ler de novo
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [{"item": SONG, "titulo": "x"}]})
        self.assertEqual(self.loops(r), {SONG: "pack"})
        st, r = chama("/api/pitch/envio", {"id": next(e["id"] for e in r["envios"] if e["contato"] == c["id"]), "acao": "desfazer"})
        self.assertEqual(self.loops(r), {SONG: None}, "desfazer o envio do pack tira a baixa")

    def test_pack_sem_resposta_da_1ce_fica_com_o_ultimo_conhecido(self):
        Falsa1CE.packs = {PACK: [B1]}
        c = self.dono(B1, B2)
        self.manda(c, "pack", PACK)
        for falha in (503, 404, 429):
            esquece_packs(arquivo=False)  # o app abriu de novo
            Falsa1CE.packs = {PACK: falha}
            for _ in range(2):
                st, r = chama("/api/pitch")
                self.assertEqual((st, self.loops(r)), (200, {B1: "pack", B2: None}), falha)
                self.assertNotIn("erro", r)
                espera_packs()
        self.assertEqual(len(Falsa1CE.packs_pedidos), 4, "depois de um erro espera antes de tentar de novo")
        # quando a 1CE volta, o que mudou no pack aparece
        esquece_packs(arquivo=False)
        Falsa1CE.packs = {PACK: [B1, B2]}
        pitch.aquecer()
        espera_packs()
        self.assertEqual(self.loops(), {B1: "pack", B2: "pack"})

    def test_pack_apagado_nao_impede_os_outros(self):
        Falsa1CE.packs = {PACK: [B1]}
        outro = "88888888-8888-4888-8888-888888888888"
        c = self.dono(B1, B2)
        self.manda(c, "pack", outro)
        self.assertEqual(self.loops(self.manda(c, "pack", PACK)), {B1: "pack", B2: None})
        self.assertEqual(sorted(Falsa1CE.packs_pedidos), [PACK, outro])

    def test_pack_lento_nao_atrasa_o_pitch(self):
        Falsa1CE.packs = {PACK: [B1]}
        c = self.dono(B1)
        Falsa1CE.pack_espera = threading.Event()
        antes, pitch.ESPERA_PACKS = pitch.ESPERA_PACKS, 0.3
        try:
            t = time.monotonic()
            r = self.manda(c, "pack", PACK)
            self.assertLess(time.monotonic() - t, pitch.ESPERA_PACKS + 2)
            self.assertEqual(self.loops(r), {B1: None})
            t = time.monotonic()
            self.assertEqual(self.loops(), {B1: None})
            self.assertLess(time.monotonic() - t, 1)
        finally:
            pitch.ESPERA_PACKS = antes
            Falsa1CE.pack_espera.set()
        espera_packs()
        self.assertEqual(self.loops(), {B1: "pack"})

    def test_loop_marcado_a_mao(self):
        c = self.dono(B1, B2)
        antes = chama("/api/pitch")[1]
        st, r = chama("/api/pitch/loop", {"contato": c["id"], "item": B1.upper(), "acao": "mandado"})
        self.assertEqual((st, self.loops(r)), (200, {B1: "marcado", B2: None}))
        self.assertEqual({k: v for k, v in r.items() if k != "contatos"}, {k: v for k, v in antes.items() if k != "contatos"})
        self.assertEqual({k: v for k, v in r["contatos"][0].items() if k != "loops"},
                         {k: v for k, v in antes["contatos"][0].items() if k != "loops"}, "a etapa e as datas não mudam")
        self.assertEqual((Falsa1CE.links, ABERTOS), ([], []))
        # a marca sobrevive a Add beats, a tirar outro beat e a mexer no resto do contato
        ls = r["contatos"][0]["loops"]
        for body in ({"loops": [*ls, {"item": SONG, "titulo": "Nova"}]}, {"loops": [{"item": B1, "titulo": "Outro nome"}]}, {"nota": "oi"}):
            st, r = chama("/api/pitch/contato", {"id": c["id"], **body})
            self.assertEqual(self.loops(r)[B1], "marcado", body)
        # um beat que saiu da lista e voltou começa sem marca, e a tela não consegue inventar uma
        chama("/api/pitch/contato", {"id": c["id"], "loops": []})
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [
            {"item": B1, "titulo": "x", "marcado": 1, "mandado": True, "mandado_por": "marcado"}]})
        self.assertEqual(self.loops(r), {B1: None})
        # o envio de verdade vale mais que a marca; desfazer tira só a marca
        chama("/api/pitch/loop", {"contato": c["id"], "item": B1, "acao": "mandado"})
        self.assertEqual(self.loops(self.manda(c, "beat", B1)), {B1: "beat"})
        st, r = chama("/api/pitch/loop", {"contato": c["id"], "item": B1, "acao": "desfazer"})
        self.assertEqual((st, self.loops(r)), (200, {B1: "beat"}))
        st, r = chama("/api/pitch/envio", {"id": r["envios"][0]["id"], "acao": "desfazer"})
        self.assertEqual(self.loops(r), {B1: None})

    def test_loop_marcado_recusas(self):
        c = self.dono(B1)
        for body, code in (({"item": B2, "acao": "mandado"}, 404), ({"item": "", "acao": "mandado"}, 404), ({"item": B1}, 400),
                           ({"item": B1, "acao": "enviado"}, 400), ({"item": B1, "acao": "mandado", "contato": "0" * 12}, 404)):
            st, r = chama("/api/pitch/loop", {"contato": c["id"], **body})
            self.assertEqual(st, code, body)
            self.assertTrue(r["erro"], body)
        chama("/api/pitch/arquivar", {"id": c["id"], "arquivar": True})
        st, r = chama("/api/pitch/loop", {"contato": c["id"], "item": B1, "acao": "mandado"})
        self.assertEqual(st, 400)
        self.assertIn("archived", r["erro"])
        self.assertEqual(self.loops(), {B1: None})
        self.assertEqual(chama("/api/pitch/loop", {"contato": c["id"], "item": B1, "acao": "mandado"}, origem=None)[0], 403)

    def test_pitch_json_antigo_continua_abrindo(self):
        velho = {"v": 1, "contatos": [
            {"id": "a" * 12, "ig": "lp", "nome": "", "tipo": "producer", "etapa": "sent", "nota": "", "criado": 1, "conversa": 1,
             "loops": [{"item": B1, "titulo": "Night Drive"}, {"item": B2, "titulo": "Glass"}], "arquivado": None, "igsid": None},
            {"id": "b" * 12, "ig": "semloops", "nome": "", "tipo": "artist", "etapa": "new", "criado": 1, "conversa": 1}],
            "envios": [{"id": "c" * 12, "contato": "a" * 12, "kind": "pack", "item": PACK, "titulo": "Winter Loops", "url": "u",
                        "status": "sent", "canal": "inbox", "criado": 1},
                       {"id": "d" * 12, "contato": "a" * 12, "kind": "beat", "item": None, "titulo": "1CE link", "url": "v",
                        "status": "sent", "canal": "inbox", "criado": 2}]}
        with open(pitch.ARQ, "w", encoding="utf-8") as f:
            json.dump(velho, f)
        Falsa1CE.packs = {PACK: [B2]}
        self.assertEqual(self.loops(), {B1: None, B2: None}, "abre antes de a 1CE responder")
        espera_packs()
        self.assertEqual(self.loops(), {B1: None, B2: "pack"})
        with open(pitch.ARQ, encoding="utf-8") as f:
            self.assertEqual(json.load(f), velho, "abrir não muda o arquivo")
        st, r = chama("/api/pitch/loop", {"contato": "a" * 12, "item": B1, "acao": "mandado"})
        self.assertEqual(self.loops(r), {B1: "marcado", B2: "pack"})
        with open(pitch.ARQ, encoding="utf-8") as f:
            texto = f.read()
        self.assertNotIn("mandado", texto, "só a marca da pessoa vai para o arquivo")
        self.assertEqual(json.loads(texto)["contatos"][0]["loops"][1], {"item": B2, "titulo": "Glass"})

    def test_modelos(self):
        st, r = chama("/api/pitch/modelos", {"beat": "Oi {name}! {title} {link}", "pack": "   "})
        self.assertEqual(r["modelos"]["beat"], "Oi {name}! {title} {link}")
        self.assertEqual(r["modelos"]["pack"], pitch.MODELOS["pack"])
        st, r = chama("/api/pitch/modelos", {"loop": "x" * 1001})
        self.assertEqual(st, 400)

    def test_arquivo_estragado_volta_da_copia_e_nao_e_apagado(self):
        ana = self.novo()
        with open(pitch.ARQ, "w", encoding="utf-8") as f:
            f.write("{quebrado")
        st, r = chama("/api/pitch/contato", {"ig": "bia", "conversa": True})
        self.assertEqual(st, 200, r)
        self.assertEqual({c["ig"] for c in chama("/api/pitch")[1]["contatos"]}, {ana["ig"], "bia"})
        danificados = glob.glob(pitch.ARQ + ".damaged-*")
        self.assertEqual(len(danificados), 1)
        with open(danificados[0], encoding="utf-8") as f:
            self.assertEqual(f.read(), "{quebrado")

    def _dois_links(self):
        c = self.novo()
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive"})
        enviado = r["envio"]
        chama("/api/pitch/envio", {"id": enviado["id"], "acao": "enviado"})
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "pack", "item": PACK, "titulo": "Winter Loops"})
        rascunho = r["envio"]
        _, r = chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B2, "titulo": "Glass"})
        chama("/api/pitch/envio", {"id": r["envio"]["id"], "acao": "descartar"})
        tok = lambda e: e["url"].rsplit("/", 1)[1]
        return enviado, rascunho, tok(enviado), tok(rascunho), tok(r["envio"])

    def test_aberturas_antes_da_1ce_ter_a_rota(self):
        self._dois_links()
        st, r = chama("/api/pitch/aberturas")
        self.assertEqual((st, r), (200, {"disponivel": False, "links": {}, "erro": None}))

    def test_aberturas_por_link(self):
        enviado, rascunho, t1, t2, t3 = self._dois_links()
        Falsa1CE.aberturas = {
            t1: {"token": t1, "found": True, "active": True, "opens": 3, "lastOpenedAt": "2026-12-20T15:00:00.000Z",
                 "plays": 2, "lastPlayedAt": "2026-12-20T15:01:00.000Z", "downloads": 1},
            t2: {"token": t2, "found": True, "active": False, "opens": True, "plays": -4, "downloads": "7"}}
        st, r = chama("/api/pitch/aberturas")
        self.assertEqual(st, 200)
        self.assertEqual(len(Falsa1CE.lotes), 1)
        self.assertEqual(sorted(Falsa1CE.lotes[0]), sorted([t1, t2]), "o link descartado não vai")
        self.assertNotIn(t3, Falsa1CE.lotes[0])
        self.assertEqual(r["links"][enviado["id"]], {"ativo": True, "aberturas": 3, "aberto": "2026-12-20T15:00:00.000Z",
                                                     "plays": 2, "tocado": "2026-12-20T15:01:00.000Z", "downloads": 1})
        self.assertEqual(r["links"][rascunho["id"]], {"ativo": False, "aberturas": 0, "aberto": None, "plays": 0,
                                                      "tocado": None, "downloads": 0})
        self.assertEqual(len(r["links"]), 2, "token que o app não pediu fica de fora")
        chama("/api/pitch/aberturas")
        self.assertEqual(len(Falsa1CE.lotes), 1, "60 s de cache")
        chama("/api/pitch/aberturas?fresco=1")
        self.assertEqual(len(Falsa1CE.lotes), 2)

    def test_aberturas_em_lotes_de_100_e_so_os_300_mais_novos(self):
        c = self.novo()
        with open(pitch.ARQ, encoding="utf-8") as f:
            d = json.load(f)
        for i in range(350):
            d["envios"].append({"id": "%012x" % i, "contato": c["id"], "kind": "beat", "item": B1, "titulo": "t",
                                "url": "https://1ce.lol/shared/" + ("k%042d" % i), "status": "sent", "criado": 1000 + i})
        pitch._gravar(d)
        Falsa1CE.aberturas = {}
        st, r = chama("/api/pitch/aberturas")
        self.assertEqual(st, 200)
        self.assertEqual([len(x) for x in Falsa1CE.lotes], [100, 100, 100])
        pedidos = {t for x in Falsa1CE.lotes for t in x}
        self.assertIn("k%042d" % 349, pedidos)
        self.assertNotIn("k%042d" % 49, pedidos)

    def test_aberturas_com_erro_da_1ce_nao_quebra_a_aba(self):
        self._dois_links()
        Falsa1CE.aberturas = 429
        st, r = chama("/api/pitch/aberturas")
        self.assertEqual(st, 200)
        self.assertTrue(r["disponivel"])
        self.assertEqual(r["links"], {})
        self.assertIn("pause", r["erro"])
        Falsa1CE.aberturas = {}
        chama("/api/pitch/aberturas")
        self.assertEqual(len(Falsa1CE.lotes), 2, "erro não fica em cache")

    def com_login(self):
        antes = sessao.ativa, sessao.token
        sessao.ativa, sessao.token = lambda: True, lambda antigo=None: CHAVE
        self.addCleanup(lambda: (setattr(sessao, "ativa", antes[0]), setattr(sessao, "token", antes[1])))
        Falsa1CE.ig_pedidos.clear()

    def test_conversas_do_instagram_passam_sem_ser_guardadas(self):
        self.com_login()
        msg = {"id": "m1", "at": "2026-12-24T19:11:07.000Z", "mine": False, "text": "<b>segredo</b>", "attachments": [], "unsupported": False}
        for rota, pedido in [("/api/pitch/ig", "status"), ("/api/pitch/ig/conversas", "conversations"),
                             ("/api/pitch/ig/conversas?after=QVFI%3D", "conversations?after=QVFI%3D"),
                             ("/api/pitch/ig/conversa?id=aWdf%3D%3D", "conversations/aWdf%3D%3D")]:
            Falsa1CE.ig = (200, {"rota": pedido, "messages": [msg]})
            self.assertEqual(chama(rota), (200, Falsa1CE.ig[1]))
            self.assertEqual(Falsa1CE.ig_pedidos[-1], pedido)
        for pasta, _, nomes_ in os.walk(DADOS):
            for n in nomes_:
                with open(os.path.join(pasta, n), "rb") as f:
                    self.assertNotIn(b"segredo", f.read(), n)

    def test_conversas_erros_chegam_com_o_codigo(self):
        self.com_login()
        for http, codigo, esperado in [(403, "instagram_messages_unavailable", 403), (409, "instagram_not_connected", 409),
                                       (409, "instagram_messages_permission_required", 409), (409, "instagram_reconnect_required", 409),
                                       (429, "instagram_rate_limited", 429), (404, "instagram_conversation_not_found", 404),
                                       (502, "instagram_unavailable", 503)]:
            Falsa1CE.ig = (http, {"error": codigo})
            st, r = chama("/api/pitch/ig/conversas")
            self.assertEqual((st, r["codigo"]), (esperado, codigo))
            self.assertNotIn(codigo, r["erro"])

    def test_conversas_pedem_login_e_recusam_ids_estranhos(self):
        Falsa1CE.ig_pedidos.clear()
        st, r = chama("/api/pitch/ig/conversas")  # com chave de API, sem login
        self.assertEqual((st, r["codigo"]), (409, "sign_in_required"))
        self.com_login()
        for rota in ["/api/pitch/ig/conversa", "/api/pitch/ig/conversa?id=..%2Fstatus", "/api/pitch/ig/conversa?id=a%0A",
                     "/api/pitch/ig/conversas?after=a%26b"]:
            self.assertEqual(chama(rota)[0], 400, rota)
        self.assertEqual(Falsa1CE.ig_pedidos, [])

    # ---- importar do Inbox (T193) ----
    def caixa(self, conversas, paginas=1):
        """conversas: {id: (ig, updatedAt, [(minha, texto, at)])}, da mais nova para a mais antiga."""
        def resp(rota):
            rota, _, q = rota.partition("?after=")
            if rota == "conversations":
                ids, n = list(conversas), int(q or 0)
                tam = -(-len(ids) // paginas) or 1
                return 200, {"username": "dono", "next": str(n + 1) if (n + 1) * tam < len(ids) else None, "conversations": [
                    {"id": i, "updatedAt": conversas[i][1], "participant": {"id": "9" + i[1:], "username": conversas[i][0]}, "last": None}
                    for i in ids[n * tam:(n + 1) * tam]]}
            c = conversas[rota.split("/")[1]]
            if isinstance(c[2], int):
                return c[2], {"error": "instagram_conversation_not_found"}
            return 200, {"id": rota, "participant": None, "messages": [
                {"id": "m", "at": a, "mine": m, "text": t, "attachments": [], "unsupported": False} for m, t, a in c[2]]}
        Falsa1CE.ig = resp

    def importa(self, **body):
        pitch.PAUSA_IMP = pitch.ESPERA_IMP = 0
        pitch._imp.update(st="parado", fim=0)
        self.addCleanup(lambda: os.path.exists(pitch.ARQ_IMP) and os.remove(pitch.ARQ_IMP))
        self.assertEqual(chama("/api/pitch/ig/importar", body)[0], 200)
        for _ in range(500):
            st, r = chama("/api/pitch/ig/importar")
            if r["st"] != "lendo":
                return r
            time.sleep(0.01)
        self.fail("a leitura não terminou")

    def test_importa_quem_recebeu_link(self):
        self.com_login()
        t1, t2 = "A" * 43, "B" * 43
        Falsa1CE.aberturas = {t1: {"token": t1, "found": True, "active": True, "item": {"kind": "pack", "id": PACK, "title": "Winter Loops"}}}
        T = "2026-12-%02dT10:00:00.000Z"
        self.caixa({
            "c1": ("Ana.Beats", T % 9, [(True, f"segredo https://1ce.lol/shared/{t1}", T % 2), (False, "valeu segredo", T % 3)]),
            "c2": ("bia", T % 8, [(False, "oi", T % 1), (True, f"1ce.lol/shared/{t2}. e https://www.1ce.lol/u/tofdidthat.", T % 4)]),
            "c3": ("caio", T % 7, [(False, f"https://1ce.lol/shared/{t1}", T % 1)]),  # ele que mandou
            "c4": ("duda", T % 6, [(True, f"https://evil1ce.lol/shared/{t1} https://x.com/1ce.lol/u/a https://1ce.lol/app", T % 1)]),
            "c5": ("edu", T % 5, 404),
        }, paginas=2)
        r = self.importa()
        self.assertEqual((r["st"], r["novos"], r["links"], r["lidas"]), ("ok", 2, 2, 4))
        d = chama("/api/pitch")[1]
        cs = {c["ig"]: c for c in d["contatos"]}
        self.assertEqual({k: c["etapa"] for k, c in cs.items()}, {"ana.beats": "replied", "bia": "sent"})
        es = {(e["contato"], e["url"].rsplit("/", 1)[1]): e for e in d["envios"]}
        ana, bia = cs["ana.beats"]["id"], cs["bia"]["id"]
        self.assertEqual(len(es), 3)
        self.assertEqual([es[ana, t1][k] for k in ("kind", "item", "titulo", "status")], ["pack", PACK, "Winter Loops", "sent"])
        self.assertEqual((es[bia, t2]["item"], es[bia, t2]["titulo"]), (None, "1CE link"))
        self.assertEqual(es[bia, "tofdidthat"]["titulo"], "1CE profile")
        for n in os.listdir(DADOS):
            if os.path.isfile(os.path.join(DADOS, n)):
                with open(os.path.join(DADOS, n), "rb") as f:
                    self.assertNotIn(b"segredo", f.read(), n)
        # de novo: relê só a que falhou e não duplica nada
        Falsa1CE.ig_pedidos.clear()
        self.assertEqual(self.importa()["novos"], 0)
        self.assertEqual([p for p in Falsa1CE.ig_pedidos if "/" in p], [])
        self.assertEqual(chama("/api/pitch")[1], d)

    def test_importar_um_pack_da_baixa_nos_loops(self):
        self.com_login()
        self.dono(B1, B2)
        t1 = "A" * 43
        Falsa1CE.packs = {PACK: [B1, B2]}
        Falsa1CE.aberturas = {t1: {"token": t1, "found": True, "active": True, "item": {"kind": "pack", "id": PACK, "title": "Winter Loops"}}}
        self.caixa({"c1": ("lp", "2026-12-09T10:00:00.000Z", [(True, f"https://1ce.lol/shared/{t1}", "2026-12-02T10:00:00.000Z")])})
        self.assertEqual(self.importa()["st"], "ok")
        self.assertEqual(self.loops(), {B1: "pack", B2: "pack"}, "a tela recarrega quando a leitura acaba: a baixa já está lá")

    def test_importar_respeita_o_que_a_pessoa_ja_tem(self):
        self.com_login()
        ana = self.novo("ana", tipo="producer", nota="minha nota", etapa="interested")["id"]
        bia = self.novo("bia")["id"]
        chama("/api/pitch/arquivar", {"id": bia})
        _, r = chama("/api/pitch/link", {"contato": ana, "kind": "beat", "item": B1, "titulo": "Night Drive"})
        url, eid = r["envio"]["url"], r["envio"]["id"]
        T = "2026-12-05T10:00:00.000Z"
        self.caixa({"c1": ("ana", T, [(True, url, T)]), "c2": ("bia", T, [(True, url, T)])})
        self.assertEqual(self.importa()["novos"], 0)
        d = chama("/api/pitch")[1]
        c = {x["id"]: x for x in d["contatos"]}
        self.assertEqual([c[ana][k] for k in ("tipo", "nota", "etapa")], ["producer", "minha nota", "interested"])
        self.assertTrue(c[bia]["arquivado"])
        self.assertEqual([(e["id"], e["status"]) for e in d["envios"]], [(eid, "sent")])
        # "Undo" depois disso vale, mesmo com mensagem nova na conversa
        chama("/api/pitch/envio", {"id": eid, "acao": "desfazer"})
        self.caixa({"c1": ("ana", "2026-12-06T10:00:00.000Z", [(True, url, T)])})
        self.importa()
        self.assertEqual(chama("/api/pitch")[1]["envios"][0]["status"], "draft")

    def test_importar_erros_e_intervalo(self):
        Falsa1CE.ig_pedidos.clear()
        st, r = chama("/api/pitch/ig/importar", {})
        self.assertEqual((st, r["codigo"]), (409, "sign_in_required"))
        self.com_login()
        Falsa1CE.ig = (409, {"error": "instagram_reconnect_required"})
        r = self.importa()
        self.assertEqual((r["st"], r["codigo"]), ("erro", "instagram_reconnect_required"))
        vezes = []
        self.caixa({})
        normal = Falsa1CE.ig
        Falsa1CE.ig = lambda p: (vezes.append(p), (429, {"error": "instagram_rate_limited"}) if len(vezes) < 3 else normal(p))[1]
        self.assertEqual(self.importa()["st"], "ok")
        self.assertEqual(len(vezes), 3)
        chama("/api/pitch/ig/importar", {})  # acabou agora: não lê de novo
        time.sleep(0.05)
        self.assertEqual(len(vezes), 3)

    def test_fotos_de_perfil(self):
        self.assertEqual(chama("/api/pitch/fotos")[1], {"faltam": 0, "fotos": {}})  # sem login não busca nada
        self.com_login()
        velho = sv.baixar
        self.addCleanup(lambda: setattr(sv, "baixar", velho))
        baixadas = []
        sv.baixar = lambda url, limite: (baixadas.append(url), PNG if "ana" in url else b"<html>")[1]
        pessoas = {"11": (200, {"id": "11", "photo": "https://scontent.cdninstagram.com/ana.jpg"}),
                   "12": (200, {"id": "12", "photo": None}), "13": (200, {"id": "13", "photo": "https://evil.example/ana.jpg"}),
                   "14": (502, {"error": "instagram_unavailable"}), "15": (200, {"id": "15", "photo": "https://x.fbcdn.net/html"})}
        Falsa1CE.ig_pedidos.clear()
        Falsa1CE.ig = lambda p: pessoas[p.split("/")[1]] if p.startswith("people/") else (200, {"username": "eu", "next": None, "conversations": [
            {"id": "c%s" % i, "participant": {"id": i, "username": "P%s" % i}} for i in pessoas]})
        pitch.PAUSA_IMP = pitch.ESPERA_IMP = 0
        pitch._fotos.update(v=None, fila={}, rodando=False, depois=0)
        chama("/api/pitch/ig/conversas")

        def espera():
            for _ in range(200):
                r = chama("/api/pitch/fotos")[1]
                if not r["faltam"]:
                    return r
                time.sleep(0.02)
            self.fail("photos did not finish")
        r = espera()
        self.assertEqual(list(r["fotos"]), ["p11"])  # quem não tem foto não aparece
        self.assertEqual(len(baixadas), 2)  # nunca baixa de fora da Meta
        with urlopen(BASE + r["fotos"]["p11"]) as x:
            self.assertEqual(x.read(), PNG)
        self.assertEqual(chama("/api/pitch/foto?p=..%2Ffotos")[0], 400)
        self.assertEqual(chama("/api/pitch/foto?p=12")[0], 404)
        n = len(Falsa1CE.ig_pedidos)
        pitch._fotos["v"] = None  # como reabrir o app: lê do disco e não busca de novo
        chama("/api/pitch/ig/conversas")
        self.assertEqual(espera()["fotos"], r["fotos"])
        self.assertEqual(len(Falsa1CE.ig_pedidos), n + 1)
        # a 1CE ainda sem a rota: desiste e espera
        Falsa1CE.ig = (404, {"error": "not_found"})
        pitch._pedir_fotos([{"ig": "nova", "igsid": "16"}, {"ig": "nova2", "igsid": "17"}])
        espera()
        self.assertEqual(Falsa1CE.ig_pedidos[-1], "people/16")
        self.assertGreater(pitch._fotos["depois"], time.time())

    def test_login_ja_comeca_a_importar(self):
        antes, vezes = (sessao.callback, pitch.importar), []
        self.addCleanup(lambda: (setattr(sessao, "callback", antes[0]), setattr(pitch, "importar", antes[1])))
        pitch.importar = vezes.append
        for ok in (False, True):
            sessao.callback = lambda q, ok=ok: ok
            with urlopen(BASE + "/callback?state=x") as r:
                self.assertEqual(r.status, 200)
            self.assertEqual(vezes, [{"agora": True}] if ok else [])

    # ---- conectar o Instagram (T196) ----
    def com_conexao(self):
        self.com_login()
        Falsa1CE.ig_inicios.clear()
        self.url = f"http://127.0.0.1:{FALSA.server_port}/auth/instagram/start?state=abc"
        Falsa1CE.ig_conectar = (200, {"authorizeUrl": self.url, "expiresIn": 600})
        antes, self.importou = pitch.importar, []
        self.addCleanup(lambda: setattr(pitch, "importar", antes))
        pitch.importar = self.importou.append

    def conecta(self):
        st, r = chama("/api/pitch/ig/conectar", {})
        self.assertEqual((st, r["st"]), (200, "pending"))
        self.assertAlmostEqual(r["ate"], time.time() + 600, delta=5)
        return Falsa1CE.ig_inicios[-1]["state"]

    def volta(self, state, resto):
        with urlopen(f"{BASE}/instagram?state={state}&{resto}") as r:
            self.assertNotIn(state, r.url, "o state sai da barra de endereço")
            self.assertEqual(r.headers["Cache-Control"], "no-store")
            return r.read().decode()

    def fluxo(self):
        return chama("/api/pitch/ig/fluxo")[1]

    def test_conectar_instagram(self):
        self.com_conexao()
        self.assertEqual(self.fluxo(), {"st": None})
        state = self.conecta()
        self.assertEqual(Falsa1CE.ig_inicios, [{"port": 8899, "state": state}])
        self.assertRegex(state, r"^[A-Za-z0-9_-]{43}$")
        self.assertEqual(ABERTOS, [self.url])
        self.assertEqual(self.fluxo()["st"], "pending")
        self.assertIn("not active", self.volta("x" * 43, "status=connected&messages=1"))
        self.assertEqual((self.fluxo()["st"], self.importou), ("pending", []), "outro state não muda nada")
        self.assertIn("Instagram connected", self.volta(state, "status=connected&messages=1"))
        self.assertEqual(self.importou, [{"agora": True}])
        self.assertEqual(self.fluxo(), {"st": "connected", "mensagens": True})
        self.assertEqual(self.fluxo(), {"st": None}, "o resultado sai uma vez só")
        self.assertIn("not active", self.volta(state, "status=connected&messages=1"))
        self.assertEqual((self.fluxo(), len(self.importou)), ({"st": None}, 1), "o state vale uma vez só")

    def test_conectar_instagram_outros_fins(self):
        self.com_conexao()
        self.assertIn("Messages were not allowed", self.volta(self.conecta(), "status=connected&messages=0"))
        self.assertEqual(self.fluxo(), {"st": "connected", "mensagens": False})
        self.volta(self.conecta(), "status=cancelled")
        self.assertEqual(self.fluxo()["st"], "cancelled")
        self.assertIn("https://1ce.lol/login", self.volta(self.conecta(), "status=error&reason=instagram_session_missing"))
        self.assertEqual(self.fluxo()["codigo"], "instagram_session_missing")
        self.assertIn("another 1CE account", self.volta(self.conecta(), "status=error&reason=instagram_other_account"))
        pagina = self.volta(self.conecta(), "status=error&reason=%3Cscript%3E")
        self.assertNotIn("<script>", pagina)
        r = self.fluxo()
        self.assertEqual((r["st"], r["codigo"]), ("error", "instagram_authorization_failed"))
        self.assertEqual(self.importou, [])

    def test_conectar_instagram_reabrir_cancelar_e_prazo(self):
        self.com_conexao()
        self.assertEqual(chama("/api/pitch/ig/reabrir", {})[0], 400)
        velho = self.conecta()
        self.assertEqual(chama("/api/pitch/ig/reabrir", {})[1]["st"], "pending")
        novo = Falsa1CE.ig_inicios[-1]["state"]
        self.assertNotEqual(velho, novo)
        self.assertIn("not active", self.volta(velho, "status=connected&messages=1"))
        self.assertEqual(chama("/api/pitch/ig/cancelar", {}), (200, {"st": None}))
        self.assertIn("not active", self.volta(novo, "status=connected&messages=1"))
        self.assertEqual((self.fluxo(), self.importou), ({"st": None}, []))
        self.conecta()
        ig_conta.FLUXO["ate"] = time.time() - 1
        self.assertEqual(chama("/api/pitch/ig/reabrir", {})[0], 400)
        self.assertEqual(self.fluxo()["st"], "expired")
        self.assertEqual(self.fluxo(), {"st": None})

        def cancela_no_meio():
            ig_conta.cancelar()
            return 200, {"authorizeUrl": self.url, "expiresIn": 600}
        Falsa1CE.ig_conectar = cancela_no_meio
        ABERTOS.clear()
        self.assertEqual(chama("/api/pitch/ig/conectar", {}), (200, {"st": None}))
        self.assertEqual(ABERTOS, [])

    def test_conectar_instagram_erros(self):
        Falsa1CE.ig_inicios.clear()
        st, r = chama("/api/pitch/ig/conectar", {})  # com chave de API, sem login
        self.assertEqual((st, r["codigo"], Falsa1CE.ig_inicios), (409, "sign_in_required", []))
        self.com_conexao()
        for http, codigo, esperado in [(403, "instagram_messages_unavailable", 403), (503, "instagram_not_configured", 503),
                                       (429, "instagram_rate_limited", 429), (409, "instagram_data_deletion_pending", 409)]:
            Falsa1CE.ig_conectar = (http, {"error": codigo})
            st, r = chama("/api/pitch/ig/conectar", {})
            self.assertEqual((st, r["codigo"]), (esperado, codigo))
            self.assertNotIn(codigo, r["erro"])
        for url in ["https://evil.example/auth/instagram/start", self.url.replace("start", "callback"), None, "file:///C:/x"]:
            Falsa1CE.ig_conectar = (200, {"authorizeUrl": url})
            self.assertEqual(chama("/api/pitch/ig/conectar", {})[0], 502, url)
        self.assertEqual((ABERTOS, self.fluxo()), ([], {"st": None}))
        self.assertEqual(chama("/api/pitch/ig/conectar", {}, origem="https://evil.example")[0], 403)

    def test_abrir_pelo_arroba_nao_guarda_nada(self):
        self.assertEqual(chama("/api/pitch/abrir", {"ig": "Ana.Beats"}), (200, {"ok": True, "url": "https://ig.me/m/ana.beats"}))
        for ig in ["", None, 7, "a/b", "a b", "ana\n", "../x", "https://evil.example", "a" * 31]:
            self.assertEqual(chama("/api/pitch/abrir", {"ig": ig})[0], 400, ig)
        self.assertEqual(ABERTOS, ["https://ig.me/m/ana.beats"])
        self.assertFalse(os.path.exists(pitch.ARQ))

    def app(self, path, body, token="segredo-do-app", **h):
        velho, server.TOKEN = server.TOKEN, "segredo-do-app"
        cab = {"Host": "127.0.0.1:8899", "Content-Type": "application/json", **({"X-Studio-Token": token} if token else {}), **h}
        try:
            with urlopen(Request(BASE + path, data=json.dumps(body).encode(), headers=cab, method="POST")) as r:
                return r.status, json.loads(r.read())
        except HTTPError as e:
            return e.code, json.loads(e.read() or b"{}")
        finally:
            server.TOKEN = velho

    def test_link_guarda_para_quem_e(self):
        a, b = self.novo(nome="Ana"), self.novo("bruno")
        for c in (a, b):
            self.assertEqual(chama("/api/pitch/link", {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "X"})[0], 200)
        self.assertEqual(Falsa1CE.pedidos_link, [{"recipient": "Ana"}, {"recipient": "@bruno"}])
        self.assertEqual(pitch._destinatario({"nome": " " + "n" * 90, "ig": "x"}), "n" * 80)

    def test_app_link_repetido_nao_duplica(self):
        c = self.novo(nome="Ana")
        t = "F" * 43
        pedido = {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "Night Drive", "token": t}
        self.assertEqual(self.app("/api/app/pitch-contato", {"contato": c["id"]}), (200, {"id": c["id"], "nome": "Ana", "ig": "ana.beats"}))
        st, r = self.app("/api/app/pitch-link", pedido)
        self.assertEqual((st, r["url"]), (200, "https://1ce.lol/shared/" + t))
        self.assertEqual(Falsa1CE.pedidos_link, [{"recipient": "Ana", "token": t}])
        self.assertEqual(self.app("/api/app/pitch-link", pedido), (200, r))
        e = chama("/api/pitch")[1]["envios"]
        self.assertEqual([(x["id"], x["status"], x["aberto"], x["enviado"], x["mensagem"]) for x in e], [(r["id"], "draft", None, None, "")])
        self.assertEqual(chama("/api/pitch")[1]["contatos"][0]["etapa"], "new")
        # a pessoa já mandou o link: repetir o passo não cria um segundo rascunho
        chama("/api/pitch/marcar", {"id": r["id"], "acao": "enviado"})
        self.assertEqual(self.app("/api/app/pitch-link", pedido), (200, r))
        self.assertEqual(len(chama("/api/pitch")[1]["envios"]), 1)
        # a resposta da 1CE se perdeu antes de gravar: o mesmo token volta e o link continua um só
        apaga_lista()
        c = self.novo(nome="Ana")
        self.app("/api/app/pitch-link", {**pedido, "contato": c["id"]})
        self.assertEqual(Falsa1CE.links, [("beat", B1, t)])
        self.assertEqual(ABERTOS, [])

    def test_app_link_erros(self):
        c = self.novo()
        pedido = {"contato": c["id"], "kind": "beat", "item": B1, "titulo": "X", "token": "F" * 43}
        for kw in ({"token": None}, {"token": "errado"}, {"Origin": BASE}, {"Origin": "https://evil.example"}):
            self.assertEqual(self.app("/api/app/pitch-link", pedido, **kw)[0], 403, kw)
        for token in (None, "curto", 7, "F" * 43 + "\n"):
            self.assertEqual(self.app("/api/app/pitch-link", {**pedido, "token": token})[0], 400)
        self.assertEqual(self.app("/api/app/outra", {})[0], 404)
        chama("/api/pitch/arquivar", {"id": c["id"], "arquivado": True})
        for rota in ("/api/app/pitch-link", "/api/app/pitch-contato"):
            st, r = self.app(rota, pedido)
            self.assertEqual((st, r["codigo"]), (409, "contact"))
            st, r = self.app(rota, {**pedido, "contato": "0" * 12})
            self.assertEqual((st, r["codigo"]), (404, "contact"))
        self.assertEqual((Falsa1CE.pedidos_link, chama("/api/pitch")[1]["envios"]), ([], []))

    def test_post_sem_origem_do_studio(self):
        st, _ = chama("/api/pitch/contato", {"ig": "ana", "conversa": True}, origem="https://evil.example")
        self.assertEqual(st, 403)
        st, _ = chama("/api/pitch/contato", {"ig": "ana", "conversa": True}, origem=None)
        self.assertEqual(st, 403)
        self.assertFalse(os.path.exists(pitch.ARQ))


if __name__ == "__main__":
    try:
        unittest.main(verbosity=2)
    finally:
        STUDIO.shutdown()
        FALSA.shutdown()
        shutil.rmtree(DADOS, ignore_errors=True)
