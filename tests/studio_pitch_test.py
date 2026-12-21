# Testes da aba Pitch do Studio (studio/pitch.py e as rotas /api/pitch* do server.py).
# Usa uma pasta de dados temporária e uma 1CE falsa em 127.0.0.1: nenhum link real é criado e nenhuma DM é aberta.
# Rodar: python -I tests/studio_pitch_test.py
import json, os, re, shutil, sys, tempfile, threading, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="pitch-test-")
B1, B2, SONG = "11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333"
PACK, SUMIU, BLOQ, RUIM = ("44444444-4444-4444-8444-444444444444", "55555555-5555-4555-8555-555555555555",
                           "66666666-6666-4666-8666-666666666666", "77777777-7777-4777-8777-777777777777")
CHAVE = "1ce_test_key"


class Falsa1CE(BaseHTTPRequestHandler):
    links = []
    auth = []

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
        if self.path == "/api/library/files/items":
            return self.responde(200, {"beats": [
                {"id": B1, "title": "Night Drive", "created_at": "2026-12-01T10:00:00Z", "track_type": "beat"},
                {"id": B2, "title": "Glass", "created_at": "2026-11-20T10:00:00Z", "track_type": "beat"},
                {"id": SONG, "title": "Glass (vocals)", "created_at": "2026-11-21T10:00:00Z", "track_type": "song", "artist_name": "Ana"},
                {"id": "not-a-uuid", "title": "Broken"}],
                "packs": [{"id": PACK, "title": "Winter Loops", "created_at": "2026-10-01T10:00:00Z", "track_count": 8}],
                "folders": []})
        self.responde(404, {"error": "not found"})

    def do_POST(self):
        Falsa1CE.auth.append(self.headers.get("Authorization"))
        n = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(n)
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
        token = ("t%042d" % len(Falsa1CE.links))[:43]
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
import pitch, server, sessao  # noqa: E402
import servicos as sv  # noqa: E402

# a "chave" da 1CE falsa: o teste nunca lê a chave nem o login guardados neste PC
sv.chave = lambda servico: CHAVE
sessao.ativa = lambda: False
ABERTOS = []
pitch._abrir_no_navegador = ABERTOS.append
STUDIO = server.Servidor(("127.0.0.1", 8899), server.H)
threading.Thread(target=STUDIO.serve_forever, daemon=True).start()
BASE = "http://127.0.0.1:8899"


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
        if os.path.exists(pitch.ARQ):
            os.remove(pitch.ARQ)
        pitch.esquecer()
        Falsa1CE.links.clear()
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
        self.assertEqual(r["packs"], [{"id": PACK, "title": "Winter Loops", "created_at": "2026-10-01T10:00:00Z", "tracks": 8}])

    def test_loops_do_produtor(self):
        c = self.novo("loopmaker", tipo="producer")
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [{"item": B1, "titulo": "Night Drive"}, {"item": B1, "titulo": "dup"}]})
        self.assertEqual(st, 200)
        self.assertEqual(r["contato"]["loops"], [{"item": B1, "titulo": "Night Drive"}])
        st, r = chama("/api/pitch/contato", {"id": c["id"], "loops": [{"item": "x"}]})
        self.assertEqual(st, 400)
        st, r = chama("/api/pitch/contato", {"id": c["id"], "tipo": "label"})
        self.assertEqual(st, 400)

    def test_modelos(self):
        st, r = chama("/api/pitch/modelos", {"beat": "Oi {name}! {title} {link}", "pack": "   "})
        self.assertEqual(r["modelos"]["beat"], "Oi {name}! {title} {link}")
        self.assertEqual(r["modelos"]["pack"], pitch.MODELOS["pack"])
        st, r = chama("/api/pitch/modelos", {"loop": "x" * 1001})
        self.assertEqual(st, 400)

    def test_arquivo_estragado_nao_e_sobrescrito(self):
        os.makedirs(os.path.dirname(pitch.ARQ), exist_ok=True)
        with open(pitch.ARQ, "w", encoding="utf-8") as f:
            f.write("{quebrado")
        st, r = chama("/api/pitch/contato", {"ig": "ana", "conversa": True})
        self.assertEqual(st, 500)
        self.assertIn("Nothing was changed", r["erro"])
        with open(pitch.ARQ, encoding="utf-8") as f:
            self.assertEqual(f.read(), "{quebrado")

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
