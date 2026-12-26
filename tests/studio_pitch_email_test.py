# Testes do envio de beats por e-mail no Pitch (studio/pitch_email.py e as rotas /api/pitch/email* do server.py).
# Usa uma pasta de dados temporária e uma 1CE falsa em 127.0.0.1: nenhum e-mail sai e nenhuma janela do Google abre.
# Rodar: python -I tests/studio_pitch_email_test.py
import json, os, re, shutil, sys, tempfile, threading, time, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="pitch-email-test-")
PORTA = 8898
B1, PACK = "11111111-1111-4111-8111-111111111111", "44444444-4444-4444-8444-444444444444"
ENVIO = "99999999-9999-4999-8999-999999999999"
REV = "a" * 64
FLUXO = "f" * 43
LIMITES = {"recipients": 10, "items": 20, "tracks": 100, "subject": 150, "message": 2000, "perDay": 50}
ESTADO = {"available": True, "reason": None, "connected": True, "account": {"email": "me@example.com"}, "suggested": None,
          "limits": LIMITES, "remainingToday": 50}
UM = {"id": ENVIO, "createdAt": "2026-12-26T21:00:00.000Z", "from": "me@example.com", "subject": "Night Drive",
      "mode": "attachments", "titles": ["Night Drive"], "done": True,
      "recipients": [{"email": "ana@example.com", "status": "sent", "at": "2026-12-26T21:00:04.000Z", "code": None, "error": None}]}


class Falsa1CE(BaseHTTPRequestHandler):
    respostas = {}  # "MÉTODO /caminho" -> (status, corpo), uma função que devolve isso, ou uma lista (uma por pedido)
    pedidos = []  # (método, caminho, corpo, Authorization)

    def log_message(self, *a):
        pass

    def atende(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n)) if n else None
        Falsa1CE.pedidos.append((self.command, self.path, body, self.headers.get("Authorization")))
        r = Falsa1CE.respostas.get(f"{self.command} {self.path}", (404, {"error": "Not found"}))
        if isinstance(r, list):
            r = r.pop(0) if len(r) > 1 else r[0]
        st, j = r() if callable(r) else r
        b = json.dumps(j).encode()
        self.send_response(st)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    do_GET = do_POST = do_DELETE = atende


FALSA = ThreadingHTTPServer(("127.0.0.1", 0), Falsa1CE)
threading.Thread(target=FALSA.serve_forever, daemon=True).start()
API = f"http://127.0.0.1:{FALSA.server_port}"
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_PORT=str(PORTA),
                  ONECE_API=API, ONECE_WEB="https://1ce.lol")
sys.path.insert(0, os.path.join(RAIZ, "studio"))
import pitch, pitch_email, server, sessao  # noqa: E402
import servicos as sv  # noqa: E402

# o login da 1CE falsa: o teste nunca lê a chave nem o login guardados neste PC
LOGIN = {"ativa": True, "tokens": []}


def _token(antigo=None):
    LOGIN["tokens"].append(antigo)
    return "dsk_a_novo" if antigo else "dsk_a_teste"


sessao.ativa = lambda: LOGIN["ativa"]
sessao.token = _token
ABERTOS = []
pitch._abrir_no_navegador = ABERTOS.append
STUDIO = server.Servidor(("127.0.0.1", PORTA), server.H)
threading.Thread(target=STUDIO.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{PORTA}"


def chama(path, body=None, origem=BASE):
    h, data = {}, None
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
        if origem:
            h["Origin"] = origem
    try:
        with urlopen(Request(BASE + path, data=data, headers=h, method="POST" if body is not None else "GET")) as r:
            if body is None:
                assert r.headers["Cache-Control"] == "no-store", path
            return r.status, json.loads(r.read())
    except HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def erro(st, codigo, texto="Text from 1CE."):
    return st, {"error": texto, "code": codigo}


class PitchEmail(unittest.TestCase):
    def setUp(self):
        pitch_email.cancelar()
        LOGIN.update(ativa=True, tokens=[])
        Falsa1CE.pedidos.clear()
        Falsa1CE.respostas = {
            "GET /api/desktop/gmail/status": (200, ESTADO),
            "POST /api/desktop/gmail/connect": self.link,
            f"GET /api/desktop/gmail/flows/{FLUXO}": (200, {"flowId": FLUXO, "status": "pending", "error": None}),
        }
        self.n = 0
        ABERTOS.clear()

    def link(self):
        self.n += 1
        return 200, {"flowId": FLUXO, "authorizeUrl": f"{API}/auth/gmail/start?state=s{self.n}", "expiresIn": 600}

    def fim(self, status, codigo=None):
        Falsa1CE.respostas[f"GET /api/desktop/gmail/flows/{FLUXO}"] = (200, {"flowId": FLUXO, "status": status, "error": codigo})

    def fluxo(self):
        return chama("/api/pitch/email/fluxo")[1]

    # ---- a conta que envia ----
    def test_estado_passa_como_a_1ce_mandou(self):
        self.assertEqual(chama("/api/pitch/email"), (200, ESTADO))
        self.assertEqual(Falsa1CE.pedidos, [("GET", "/api/desktop/gmail/status", None, "Bearer dsk_a_teste")])

    def test_sem_login_nao_chama_a_1ce(self):
        LOGIN["ativa"] = False
        st, r = chama("/api/pitch/email")
        self.assertEqual((st, r["available"], r["reason"], r["connected"]), (200, False, "sign_in", False))
        self.assertEqual(set(r), set(ESTADO), "a tela lê sempre os mesmos campos")
        for path, body in [("conectar", {}), ("desconectar", {}), ("revisar", {}), ("enviar", {}),
                           ("repetir", {"id": ENVIO}), ("envio?id=" + ENVIO, None), ("envios", None)]:
            st, r = chama("/api/pitch/email/" + path, body)
            self.assertEqual((st, r.get("codigo")), (409, "sign_in_required"), path)
        self.assertEqual((Falsa1CE.pedidos, ABERTOS), ([], []))

    def test_1ce_ainda_sem_a_rota_e_so_indisponivel(self):
        for r in [erro(403, "desktop_route_forbidden"), (404, {"error": "Not found"})]:
            Falsa1CE.respostas["GET /api/desktop/gmail/status"] = r
            st, r = chama("/api/pitch/email")
            self.assertEqual((st, r["available"], r["reason"]), (200, False, "not_ready"))
        Falsa1CE.respostas["GET /api/desktop/gmail/status"] = (500, {"error": "boom"})
        self.assertEqual(chama("/api/pitch/email")[0], 502, "uma falha de verdade não vira indisponível")

    def test_login_que_acabou(self):
        Falsa1CE.respostas["GET /api/desktop/gmail/status"] = [erro(401, "desktop_session_expired"), (200, ESTADO)]
        self.assertEqual(chama("/api/pitch/email")[1]["available"], True, "um 401 renova o acesso uma vez")
        self.assertEqual([p[3] for p in Falsa1CE.pedidos], ["Bearer dsk_a_teste", "Bearer dsk_a_novo"])
        Falsa1CE.respostas["GET /api/desktop/gmail/status"] = erro(401, "desktop_session_expired")
        self.assertEqual(chama("/api/pitch/email")[1]["reason"], "sign_in")
        Falsa1CE.respostas["POST /api/desktop/emails"] = erro(401, "desktop_session_expired")
        st, r = chama("/api/pitch/email/enviar", {"id": ENVIO})
        self.assertEqual((st, r["codigo"], r["erro"]), (409, "sign_in_required", sv.EXPIROU))

    def test_desconectar(self):
        Falsa1CE.respostas["DELETE /api/desktop/gmail/connection"] = erro(503, "gmail_disconnect_retry", "Try again.")
        self.assertEqual(chama("/api/pitch/email/desconectar", {}), (503, {"erro": "Try again.", "codigo": "gmail_disconnect_retry"}))
        fora = {**ESTADO, "connected": False, "account": None}
        Falsa1CE.respostas.update({"DELETE /api/desktop/gmail/connection": (200, {"ok": True}), "GET /api/desktop/gmail/status": (200, fora)})
        self.assertEqual(chama("/api/pitch/email/desconectar", {}), (200, fora))

    # ---- conectar ----
    def test_conectar_na_conta_sugerida(self):
        self.assertEqual(self.fluxo(), {"st": None})
        st, r = chama("/api/pitch/email/conectar", {})
        self.assertEqual((st, set(r), r["st"]), (200, {"st", "ate"}, "pending"), "o id e o link não vão para a tela")
        self.assertAlmostEqual(r["ate"], time.time() + 600, delta=5)
        self.assertEqual(Falsa1CE.pedidos[-1][:3], ("POST", "/api/desktop/gmail/connect", {"other": False}))
        self.assertEqual(ABERTOS, [f"{API}/auth/gmail/start?state=s1"])
        self.assertEqual(self.fluxo(), r)
        self.fim("connected")
        self.assertEqual(self.fluxo(), {"st": "connected"})
        self.assertEqual(self.fluxo(), {"st": None}, "o resultado sai uma vez só")

    def test_conectar_outros_fins(self):
        for status, codigo, st, trecho in [("cancelled", None, "cancelled", "cancelled in Google"),
                                           ("error", "gmail_scope_missing", "error", "permission to send"),
                                           ("error", "gmail_denied", "error", "did not allow"),
                                           ("error", "gmail_unavailable", "error", "not responding"),
                                           ("error", "gmail_session_missing", "error", "not signed in to 1CE"),
                                           ("error", "gmail_other_account", "error", "another 1CE account"),
                                           ("error", "<script>", "error", "did not finish"),
                                           ("error", None, "error", "did not finish")]:
            chama("/api/pitch/email/conectar", {})
            self.fim(status, codigo)
            r = self.fluxo()
            self.assertEqual(r["st"], st)
            self.assertIn(trecho, r["msg"])
            self.assertNotIn("<", r["msg"])
            self.assertEqual(self.fluxo(), {"st": None})

    def test_reabrir_pede_outro_link_para_a_mesma_conta(self):
        self.assertEqual(chama("/api/pitch/email/reabrir", {})[0], 400)
        chama("/api/pitch/email/conectar", {"outra": True})
        self.assertEqual(chama("/api/pitch/email/reabrir", {})[1]["st"], "pending")
        self.assertEqual([p[2] for p in Falsa1CE.pedidos], [{"other": True}, {"other": True}])
        self.assertEqual(ABERTOS, [f"{API}/auth/gmail/start?state=s1", f"{API}/auth/gmail/start?state=s2"])

    def test_prazo_e_cancelar(self):
        chama("/api/pitch/email/conectar", {})
        pitch_email.FLUXO["ate"] = time.time() - 1
        self.assertEqual(chama("/api/pitch/email/reabrir", {})[0], 400)
        self.assertEqual(self.fluxo(), {"st": "expired", "msg": pitch_email.EXPIROU})
        self.assertEqual(self.fluxo(), {"st": None})
        chama("/api/pitch/email/conectar", {})
        Falsa1CE.respostas[f"GET /api/desktop/gmail/flows/{FLUXO}"] = erro(404, "gmail_flow_not_found")
        self.assertEqual(self.fluxo()["st"], "expired")
        chama("/api/pitch/email/conectar", {})
        self.assertEqual(chama("/api/pitch/email/cancelar", {}), (200, {"st": None}))
        self.assertEqual(self.fluxo(), {"st": None})

    def test_falha_ao_acompanhar_nao_perde_a_janela(self):
        chama("/api/pitch/email/conectar", {})
        Falsa1CE.respostas[f"GET /api/desktop/gmail/flows/{FLUXO}"] = (500, {})
        self.assertEqual(chama("/api/pitch/email/fluxo")[0], 502)
        self.fim("connected")
        self.assertEqual(self.fluxo(), {"st": "connected"})

    def test_cancelar_enquanto_a_1ce_responde(self):
        def cancela():
            pitch_email.cancelar()
            return self.link()
        Falsa1CE.respostas["POST /api/desktop/gmail/connect"] = cancela
        self.assertEqual(chama("/api/pitch/email/conectar", {}), (200, {"st": None}))
        self.assertEqual(ABERTOS, [], "não abre uma janela cancelada")
        Falsa1CE.respostas["POST /api/desktop/gmail/connect"] = self.link
        chama("/api/pitch/email/conectar", {})

        def recomeca():
            pitch_email.conectar({})
            return 200, {"flowId": FLUXO, "status": "cancelled", "error": None}
        Falsa1CE.respostas[f"GET /api/desktop/gmail/flows/{FLUXO}"] = recomeca
        self.assertEqual(self.fluxo()["st"], "pending", "o fim da janela antiga não fecha a nova")

    def test_trocar_a_conta_1ce_esquece_a_janela(self):
        antes = sessao.sair, server.contas.remover, server._contas
        self.addCleanup(lambda: (setattr(sessao, "sair", antes[0]), setattr(server.contas, "remover", antes[1]),
                                 setattr(server, "_contas", antes[2])))
        sessao.sair = lambda: None
        server.contas.remover = lambda svc: None
        server._contas = lambda: {}
        chama("/api/pitch/email/conectar", {})
        self.assertEqual(chama("/api/contas/onece/sair", {})[0], 200)
        self.assertIsNone(pitch_email.FLUXO["vez"])

    def test_link_estranho_nao_abre(self):
        bom = f"{API}/auth/gmail/start?state=s"
        for r in [{"flowId": FLUXO, "authorizeUrl": u} for u in ["https://evil.example/auth/gmail/start", bom.replace("start", "callback"),
                                                                "file:///C:/x", None]] + [{"flowId": "../x", "authorizeUrl": bom}, {}, []]:
            Falsa1CE.respostas["POST /api/desktop/gmail/connect"] = (200, r)
            self.assertEqual(chama("/api/pitch/email/conectar", {})[0], 502, r)
        Falsa1CE.respostas["POST /api/desktop/gmail/connect"] = erro(503, "email_not_ready", "E-mail is not available yet.")
        self.assertEqual(chama("/api/pitch/email/conectar", {}), (503, {"erro": "E-mail is not available yet.", "codigo": "email_not_ready"}))
        self.assertEqual((ABERTOS, self.fluxo()), ([], {"st": None}))

    # ---- revisar, enviar e acompanhar ----
    def test_revisar(self):
        itens = [{"kind": "pack", "id": PACK}, {"kind": "beat", "id": B1}]
        preparando = {"status": "preparing", "ready": 3, "total": 5}
        Falsa1CE.respostas["POST /api/desktop/emails/review"] = (200, preparando)
        self.assertEqual(chama("/api/pitch/email/revisar", {"items": itens, "to": ["ana@example.com"], "x": 1}), (200, preparando))
        chama("/api/pitch/email/revisar", {"items": itens})
        self.assertEqual([p[2] for p in Falsa1CE.pedidos], [{"items": itens, "to": ["ana@example.com"]}, {"items": itens, "to": []}])

    def test_enviar_manda_so_o_que_foi_revisado(self):
        Falsa1CE.respostas["POST /api/desktop/emails"] = (200, UM)
        pedido = {"id": ENVIO, "items": [{"kind": "beat", "id": B1}], "to": ["ana@example.com"], "subject": "Night Drive",
                  "message": "Hey\nhere", "revision": REV}
        self.assertEqual(chama("/api/pitch/email/enviar", {**pedido, "repeat": "yes", "from": "x"}), (200, UM))
        self.assertEqual(Falsa1CE.pedidos[-1][2], {**pedido, "repeat": False}, "só um true de verdade repete")
        chama("/api/pitch/email/enviar", {**pedido, "repeat": True})
        self.assertEqual([p[2]["repeat"] for p in Falsa1CE.pedidos], [False, True])
        self.assertEqual(len(Falsa1CE.pedidos), 2, "um pedido da tela é um pedido na 1CE")

    def test_erros_chegam_com_o_texto_e_o_codigo_da_1ce(self):
        for st, codigo in [(400, "email_invalid"), (404, "email_item_missing"), (409, "email_no_tracks"), (409, "email_links_blocked"),
                           (409, "email_connect_required"), (409, "review_changed"), (409, "already_sent"), (409, "email_id_used"),
                           (429, "email_limit"), (503, "email_not_ready"), (503, "email_track_unavailable"), (503, "gmail_unavailable")]:
            texto = f'"Night Drive" says {codigo}.'
            Falsa1CE.respostas["POST /api/desktop/emails"] = erro(st, codigo, texto)
            self.assertEqual(chama("/api/pitch/email/enviar", {"id": ENVIO}), (st, {"erro": texto, "codigo": codigo}))
        Falsa1CE.respostas["POST /api/desktop/emails"] = erro(429, "too_many_requests")
        st, r = chama("/api/pitch/email/enviar", {"id": ENVIO})
        self.assertEqual((st, r["codigo"]), (429, "too_many_requests"))
        self.assertEqual(len(Falsa1CE.pedidos), 13, "nenhum erro repete o envio sozinho")

    def test_acompanhar_e_repetir(self):
        Falsa1CE.respostas.update({f"GET /api/desktop/emails/{ENVIO}": (200, UM), "GET /api/desktop/emails": (200, {"sends": [UM]}),
                                   f"POST /api/desktop/emails/{ENVIO}/retry": (200, UM)})
        self.assertEqual(chama("/api/pitch/email/envio?id=" + ENVIO.upper()), (200, UM))
        self.assertEqual(chama("/api/pitch/email/envios"), (200, {"sends": [UM]}))
        for confirma, vai in [(None, False), ("true", False), (True, True)]:
            self.assertEqual(chama("/api/pitch/email/repetir", {"id": ENVIO, "emails": ["ana@example.com"], "confirm": confirma}), (200, UM))
            self.assertEqual(Falsa1CE.pedidos[-1][2], {"emails": ["ana@example.com"], "confirm": vai})
        n = len(Falsa1CE.pedidos)
        for ident in ["", "x", "../gmail/status", ENVIO + "/retry"]:
            self.assertEqual(chama("/api/pitch/email/envio?id=" + ident)[1]["codigo"], "email_not_found")
            self.assertEqual(chama("/api/pitch/email/repetir", {"id": ident})[0], 404)
        self.assertEqual(len(Falsa1CE.pedidos), n, "um id inválido nem chega à 1CE")

    def test_outra_origem_nao_envia(self):
        for path in ["conectar", "reabrir", "cancelar", "desconectar", "revisar", "enviar", "repetir"]:
            for origem in ["https://evil.example", None]:
                self.assertEqual(chama("/api/pitch/email/" + path, {"id": ENVIO}, origem=origem)[0], 403)
            self.assertEqual(chama("/api/pitch/email/" + path)[0], 404, "um GET não envia nada")
        self.assertEqual((Falsa1CE.pedidos, ABERTOS), ([], []))

    def test_nada_fica_guardado_neste_pc(self):
        Falsa1CE.respostas.update({"POST /api/desktop/emails": (200, UM), "GET /api/desktop/emails": (200, {"sends": [UM]})})
        chama("/api/pitch/email/enviar", {"id": ENVIO, "to": ["ana@example.com"]})
        chama("/api/pitch/email/envios")
        for pasta, _, nomes in os.walk(DADOS):
            for nome in nomes:
                with open(os.path.join(pasta, nome), "rb") as f:
                    self.assertNotIn(b"example.com", f.read(), nome)

    def test_o_app_nativo_nao_envia(self):
        with open(os.path.join(RAIZ, "studio", "server.py"), encoding="utf-8") as f:
            self.assertFalse(re.search(r"/api/app/[\w-]*email", f.read()), "enviar exige a revisão na tela")


if __name__ == "__main__":
    try:
        unittest.main(verbosity=1)
    finally:
        STUDIO.shutdown()
        FALSA.shutdown()
        shutil.rmtree(DADOS, ignore_errors=True)
