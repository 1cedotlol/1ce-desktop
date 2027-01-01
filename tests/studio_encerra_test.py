# Testes de quando o app pode fechar o Studio para atualizar (studio/encerra.py e as rotas dele em server.py).
# Usa uma pasta de dados temporária: nenhum login real é lido e nada sai deste PC.
# Rodar: python -I tests/studio_encerra_test.py
import json, os, shutil, sys, tempfile, threading, time, unittest
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="encerra-test-")
PORTA = 8897
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_PORT=str(PORTA), STUDIO_TOKEN="segredo-do-app")
sys.path.insert(0, os.path.join(RAIZ, "studio"))
import encerra, migracao, nomes, pitch_email, server, sessao, stems  # noqa: E402

encerra.ESPERA = 0.3
BASE = f"http://127.0.0.1:{PORTA}"


def pede(path, body=None, **cab):
    dados = None if body is None else json.dumps(body).encode()
    try:
        with urlopen(Request(BASE + path, data=dados, headers={"Content-Type": "application/json", **cab}), timeout=10) as r:
            return r.status, json.loads(r.read())
    except HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def janela(path, body):
    return pede(path, body, Origin=BASE)


def app(path, body=None, **cab):
    st, r = pede(path, body, **{"X-Studio-Token": "segredo-do-app", **cab})
    return r["motivos"] if st == 200 else st


def tela(n):
    return janela("/api/tela", {"n": n, "itens": {"studio-v5": str(n)}})


class Preso:
    """Um pedido da janela que só acaba quando o teste deixa."""
    def __init__(self, path, body, alvo, nome, r=None):
        self.entrou, self.solta = threading.Event(), threading.Event()

        def fn(*a, **k):
            self.entrou.set()
            self.solta.wait(10)
            return {} if r is None else r
        self.troca = mock.patch.object(alvo, nome, fn)
        self.fio = threading.Thread(target=janela, args=(path, body))

    def __enter__(self):
        self.troca.start()
        self.fio.start()
        assert self.entrou.wait(5)
        return self

    def __exit__(self, *a):
        self.solta.set()
        self.fio.join(10)
        self.troca.stop()


class Encerrar(unittest.TestCase):
    def setUp(self):
        self.volta = mock.patch.object(encerra, "VALE", 60)
        self.volta.start()

    def tearDown(self):
        self.volta.stop()
        if encerra._fechando:
            encerra._volta()
        stems.JOBS.clear()
        migracao.JOB["ativo"] = False

    def test_so_o_app_pode_pedir(self):
        self.assertEqual(pede("/api/app/encerrar", {})[0], 403)
        self.assertEqual(pede("/api/app/trabalho")[0], 403)
        self.assertEqual(app("/api/app/encerrar", {}, Origin=BASE), 403)
        self.assertEqual(tela(1), (200, {"ok": True}))

    def test_parado_fecha_e_nao_aceita_mais_nada(self):
        self.assertEqual(app("/api/app/trabalho"), [])
        self.assertEqual(app("/api/app/encerrar", {}), [])
        st, r = tela(2)
        self.assertEqual(st, 503)
        self.assertIn("about to update", r["erro"])
        self.assertEqual(pede("/callback?state=x&code=y")[0], 503)
        # a renovação do login espera: o token novo nunca fica pela metade
        self.assertFalse(sessao._lock.acquire(timeout=0.05))
        self.assertEqual(app("/api/app/encerrar", {}), ["busy"])

    def test_se_o_app_nao_fechar_tudo_volta(self):
        with mock.patch.object(encerra, "VALE", 0.2):
            self.assertEqual(app("/api/app/encerrar", {}), [])
        time.sleep(0.6)
        self.assertEqual(tela(3), (200, {"ok": True}))
        self.assertTrue(sessao._lock.acquire(timeout=0.05))
        sessao._lock.release()

    def test_envio_em_andamento_diz_o_motivo(self):
        stems.JOBS["a"] = {"ativo": True}
        self.assertEqual((app("/api/app/trabalho"), app("/api/app/encerrar", {})), (["upload"], ["upload"]))
        stems.JOBS["a"]["ativo"] = False
        migracao.JOB["ativo"] = True
        self.assertEqual((app("/api/app/trabalho"), app("/api/app/encerrar", {})), (["upload"], ["upload"]))
        migracao.JOB["ativo"] = False
        self.assertEqual(tela(4)[0], 200, "um motivo não fecha a porta")
        self.assertEqual(app("/api/app/encerrar", {}), [])

    def test_email_e_nomes_tem_nome_proprio(self):
        # as funções são lidas a cada pedido, então a troca vale para a rota
        for path, body, alvo, nome, motivo in [
                ("/api/pitch/email/enviar", {}, pitch_email, "enviar", "pitch"),
                ("/api/pitch/email/repetir", {}, pitch_email, "repetir", "pitch"),
                ("/api/nomes/aplicar", {}, nomes, "aplicar", "files")]:
            with Preso(path, body, alvo, nome):
                self.assertEqual((app("/api/app/trabalho"), app("/api/app/encerrar", {})), ([motivo], [motivo]), path)
        self.assertEqual(app("/api/app/trabalho"), [])

    def test_a_gravacao_curta_acaba_antes(self):
        with mock.patch.object(encerra, "ESPERA", 5), Preso("/api/tela", {}, server, "_salvar_tela") as p:
            self.assertEqual(app("/api/app/trabalho"), [], "o que acaba logo não impede o clique")
            threading.Timer(0.2, p.solta.set).start()
            self.assertEqual(app("/api/app/encerrar", {}), [])
            self.assertEqual(encerra._pedidos, [])

    def test_a_gravacao_que_nao_acaba_impede(self):
        with Preso("/api/tela", {}, server, "_salvar_tela"):
            self.assertEqual(app("/api/app/encerrar", {}), ["busy"])
        self.assertEqual(tela(5)[0], 200)

    def test_renovacao_do_login_em_andamento_impede(self):
        with sessao._lock:
            self.assertEqual(app("/api/app/encerrar", {}), ["busy"])
            self.assertEqual(tela(6)[0], 200)
        self.assertEqual(app("/api/app/encerrar", {}), [])


if __name__ == "__main__":
    servidor = server.Servidor(("127.0.0.1", PORTA), server.H)
    threading.Thread(target=servidor.serve_forever, daemon=True).start()
    try:
        unittest.main()
    finally:
        servidor.shutdown()
        shutil.rmtree(DADOS, ignore_errors=True)
