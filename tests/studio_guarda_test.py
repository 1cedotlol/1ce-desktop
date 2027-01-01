# Testes do que não pode se perder (studio/guarda.py, a sessão da 1CE e a cópia da janela em /api/tela).
# Usa uma pasta de dados temporária e uma 1CE falsa em memória: nenhum login real é lido.
# Rodar: python -I tests/studio_guarda_test.py
import glob, json, os, shutil, subprocess, sys, tempfile, threading, time, unittest
from unittest import mock

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="guarda-test-")
AVISOS = os.path.join(DADOS, "avisos-do-app")
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_AVISOS=AVISOS, STUDIO_PORT="8898")
sys.path.insert(0, os.path.join(RAIZ, "studio"))
import biblioteca as bib  # noqa: E402
import contas, guarda, server, sessao  # noqa: E402
import servicos as sv  # noqa: E402

guarda.ESPERA = 0.2  # os testes de arquivo ocupado não precisam esperar os 2 s de verdade


def poe(path, dados):
    with open(path, "wb") as f:
        f.write(dados)


def le(path):
    with open(path, "rb") as f:
        return f.read()


def avisos():
    return [(a["what"], a["state"]) for a in (json.loads(le(p)) for p in sorted(glob.glob(os.path.join(AVISOS, "*.json"))))]


def reabre():
    """O app fechou e abriu de novo: nada do que estava na memória continua."""
    guarda._conferidos.clear()
    guarda._memoria.clear()


def preso(*paths):
    """Outro programa não deixa trocar estes arquivos."""
    trocar = os.replace

    def replace(de, para):
        if para in paths:
            raise PermissionError(13, "em uso")
        return trocar(de, para)
    return mock.patch.object(guarda.os, "replace", replace)


class Queda(BaseException):
    """O app morreu aqui: nada depois deste ponto roda."""


def cai_na_troca(n):
    """Queda logo antes da enésima troca de arquivo. Na renovação do login: 1 = antes da cópia, 2 = entre a cópia e o arquivo."""
    trocar, vez = os.replace, [0]

    def replace(de, para):
        vez[0] += 1
        if vez[0] == n:
            raise Queda
        return trocar(de, para)
    return mock.patch.object(guarda.os, "replace", replace)


class Base(unittest.TestCase):
    def setUp(self):
        shutil.rmtree(DADOS, ignore_errors=True)
        os.makedirs(DADOS)
        reabre()


class Guarda(Base):
    def test_gravar_com_outras_threads_lendo_nunca_falha(self):
        # antes: no Windows a troca dava "acesso negado" sempre que outra thread estava com o arquivo aberto
        for path, ler, gravar in ((bib.CONFIG, lambda p: guarda.ler(p, {}), guarda.gravar),
                                  (contas.ARQ, guarda.ler_numerado, guarda.gravar_numerado)):
            with self.subTest(path=os.path.basename(path)):
                gravar(path, {"v": 0, "cheio": "x" * 20000})
                fim, erros = threading.Event(), []

                def leitor():
                    while not fim.is_set():
                        try:
                            if "v" not in ler(path):
                                erros.append("leu vazio")
                        except OSError as e:
                            erros.append(repr(e))
                ts = [threading.Thread(target=leitor) for _ in range(6)]
                [t.start() for t in ts]
                try:
                    for i in range(1, 26):
                        gravar(path, {"v": i, "cheio": "x" * 20000})
                finally:
                    fim.set()
                    [t.join() for t in ts]
                self.assertEqual(erros, [])
                self.assertEqual(ler(path)["v"], 25)
                self.assertEqual(avisos(), [])

    def test_primeira_vez_nao_avisa_nem_cria_arquivo(self):
        self.assertEqual(bib.config(), {"pastas": [], "tags": []})
        self.assertEqual((avisos(), os.listdir(DADOS)), ([], []))

    def test_queda_de_luz_volta_da_copia_e_avisa_uma_vez(self):
        for ruim in (b"\0" * 300, b"", b'{"pastas": ["C:\\\\Be', b"[1]", b'{"pastas": "C:"}'):
            with self.subTest(ruim=ruim[:12]):
                self.setUp()
                bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
                poe(bib.CONFIG, ruim)
                self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
                self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
                self.assertEqual(avisos(), [("folders", "restored")])
                self.assertEqual([le(p) for p in glob.glob(bib.CONFIG + ".damaged-*")], [ruim])
                self.assertEqual(le(bib.CONFIG), le(bib.CONFIG + ".bak"))

    def test_danificados_nao_se_acumulam(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        for n in range(6):
            poe(bib.CONFIG, b"\0" * (n + 1))
            self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
        poe(bib.CONFIG, b"")
        poe(bib.CONFIG + ".bak", b"\0" * 9)
        bib.config()
        self.assertEqual([len(le(p)) for p in guarda.danificados(bib.CONFIG)], [6, 0, 9])  # os 3 últimos, contando a cópia
        self.assertEqual(avisos(), [("folders", "restored"), ("folders", "lost")])  # um de cada, até o "Got it"
        for p in glob.glob(os.path.join(AVISOS, "*.json")):
            os.remove(p)
        poe(bib.CONFIG, b"\0")
        bib.config()
        self.assertEqual(avisos(), [("folders", "lost")])  # um dano novo depois do "Got it" avisa de novo

    def test_o_danificado_mais_novo_fica_mesmo_com_o_relogio_atrasado(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        for n in range(1, 4):
            p = f"{bib.CONFIG}.damaged-2999010{n}-000000"
            poe(p, b"\0" * n)
            os.utime(p, (32472144000 + n, 32472144000 + n))
        for n in (7, 8):
            poe(bib.CONFIG, b"\0" * n)
            self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
        self.assertEqual([len(le(p)) for p in guarda.danificados(bib.CONFIG)], [3, 7, 8])

    def test_arquivo_sumido_volta_da_copia(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        os.remove(bib.CONFIG)
        self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
        self.assertEqual(avisos(), [("folders", "restored")])

    def test_os_dois_danificados_comeca_vazio_com_aviso_e_guarda_os_dois(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        poe(bib.CONFIG, b"\0\0")
        poe(bib.CONFIG + ".bak", b"\0")
        self.assertEqual(bib.config()["pastas"], [])
        self.assertEqual(avisos(), [("folders", "lost")])
        self.assertEqual(sorted(le(p) for p in glob.glob(os.path.join(DADOS, "*.damaged-*"))), [b"\0", b"\0\0"])
        bib.config()
        self.assertEqual(len(avisos()), 1)

    def test_arquivo_de_uma_versao_antiga_ganha_copia_na_primeira_leitura(self):
        poe(bib.CONFIG, b'\xef\xbb\xbf{"pastas": ["C:\\\\Beats"]}')
        self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
        self.assertEqual(le(bib.CONFIG), le(bib.CONFIG + ".bak"))

    def test_ocupado_usa_a_copia_e_sem_copia_da_erro_em_vez_de_vazio(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        antes, abrir = le(bib.CONFIG), open

        def ocupado(p, *a, **k):
            if p == bib.CONFIG:
                raise PermissionError(13, "em uso")
            return abrir(p, *a, **k)
        with mock.patch.object(guarda, "open", ocupado, create=True):
            self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
            os.remove(bib.CONFIG + ".bak")
            with self.assertRaises(OSError):
                bib.config()
        self.assertEqual((le(bib.CONFIG), avisos()), (antes, []))

    def test_falha_ao_trocar_deixa_o_arquivo_antigo_e_diz_que_falhou(self):
        bib.salvar_config({"pastas": ["C:\\Beats"], "tags": []})
        with mock.patch.object(guarda.os, "replace", side_effect=PermissionError(13, "em uso")):
            with self.assertRaises(OSError):
                bib.salvar_config({"pastas": [], "tags": []})
        self.assertEqual(bib.config()["pastas"], ["C:\\Beats"])
        self.assertEqual(glob.glob(os.path.join(DADOS, "*.tmp")), [])


def par(n, vence=900):
    return {"a": f"dsk_a_{n:024d}", "r": f"dsk_r_{n:024d}", "ae": time.time() + vence, "re": 0}


class Falsa1CE:
    """A renovação da 1CE: cada token de renovação vale uma vez; usar de novo encerra a sessão."""
    def __init__(self, n):
        self.n, self.viva, self.resposta = n, True, None

    def __call__(self, path, body=None, bearer=None, timeout=30):
        if self.resposta:
            return self.resposta
        if path.endswith("/revoke"):
            return 200, {}
        if not self.viva or body["refreshToken"] != par(self.n)["r"]:
            self.viva = False
            return 401, {"code": "desktop_session_revoked"}
        self.n += 1
        p = par(self.n)
        return 200, {"accessToken": p["a"], "refreshToken": p["r"], "expiresIn": 900}


class Sessao(Base):
    def setUp(self):
        super().setUp()
        contas.salvar("onece", json.dumps(par(1, vence=0)), {"modo": "sessao", "email": "p@example.com"})
        self.api = Falsa1CE(1)
        p = mock.patch.object(sessao, "_post", self.api)
        p.start()
        self.addCleanup(p.stop)

    def guardado(self):
        return json.loads(contas.ler("onece"))["r"]

    def test_login_danificado_volta_da_copia(self):
        poe(contas.ARQ, b"\0" * 500)
        self.assertTrue(sessao.ativa())
        self.assertEqual(sessao.token(), par(2)["a"])
        self.assertEqual(avisos(), [("signin", "restored")])

    def vivo_com(self, n):
        """O login é o par n, a 1CE aceita renovar com ele, e os dois arquivos ficam iguais, sem sobras."""
        self.assertEqual(self.guardado(), par(n)["r"])
        self.assertEqual(sessao.token(antigo=par(n)["a"]), par(n + 1)["a"])
        self.assertTrue(self.api.viva)
        self.assertEqual(le(contas.ARQ), le(contas.ARQ + ".bak"))
        self.assertEqual(glob.glob(os.path.join(DADOS, "*.tmp")), [])

    def test_queda_em_cada_ponto_da_renovacao_fica_com_o_token_novo(self):
        for ponto in (1, 2):
            with self.subTest(ponto=ponto):
                self.setUp()
                with cai_na_troca(ponto), self.assertRaises(Queda):
                    sessao.token()
                self.assertEqual(self.api.n, 2)  # o token antigo já foi gasto na 1CE
                reabre()
                self.vivo_com(2)
                self.assertEqual(avisos(), [])

    def test_queda_entre_a_copia_e_o_arquivo_com_o_arquivo_danificado(self):
        with cai_na_troca(2), self.assertRaises(Queda):
            sessao.token()
        poe(contas.ARQ, b"\0" * 500)
        reabre()
        self.vivo_com(2)
        self.assertEqual(avisos(), [("signin", "restored")])

    def test_arquivo_preso_na_renovacao_o_login_fica_na_copia(self):
        with preso(contas.ARQ):
            self.assertEqual(sessao.token(), par(2)["a"])
            self.assertEqual(sessao.token(antigo=par(2)["a"]), par(3)["a"])
            reabre()
            self.assertEqual(sessao.token(), par(3)["a"])  # mesmo se o app fechar com o arquivo ainda preso
        self.vivo_com(3)

    def test_os_dois_presos_o_login_vale_na_memoria_e_e_gravado_depois(self):
        with preso(contas.ARQ, contas.ARQ + ".bak"):
            self.assertEqual(sessao.token(), par(2)["a"])
            self.assertEqual(sessao.token(), par(2)["a"])  # sem gastar de novo a renovação antiga
        reg = json.loads(le(contas.ARQ))
        self.assertEqual(sessao.token(), par(2)["a"])
        self.assertNotEqual(json.loads(le(contas.ARQ))["onece"], reg["onece"])
        reabre()
        self.vivo_com(2)

    def test_copia_atrasada_nunca_volta(self):
        with preso(contas.ARQ + ".bak"):
            sessao.token()
            poe(contas.ARQ, b"\0")  # o arquivo estraga com a cópia ainda no token antigo
            self.assertEqual(self.guardado(), par(2)["r"])
            self.assertEqual(sessao.token(antigo=par(2)["a"]), par(3)["a"])
            reabre()
            self.assertEqual(self.guardado(), par(3)["r"])
        self.vivo_com(3)

    def test_arquivo_de_antes_sem_numero_vale_mais_que_a_copia(self):
        # a alpha.21 grava só o arquivo: voltar para ela e atualizar de novo não pode trazer o token da cópia
        d = json.loads(le(contas.ARQ))
        poe(contas.ARQ + ".bak", le(contas.ARQ))
        contas.trocar("onece", json.dumps(par(5)))
        novo = json.loads(le(contas.ARQ))
        novo["n"] = d["n"]
        poe(contas.ARQ, guarda.em_json(novo))
        poe(contas.ARQ + ".bak", guarda.em_json(d))
        reabre()
        self.assertEqual(self.guardado(), par(5)["r"])

    def test_copia_e_danificados_do_login_tem_a_mesma_protecao_e_somem_ao_sair(self):
        meio = le(contas.ARQ)[:-5]  # danificado, mas com o token cifrado dentro
        for _ in range(5):
            poe(contas.ARQ, meio)
            self.assertTrue(sessao.ativa())
        danificados = guarda.danificados(contas.ARQ)
        self.assertEqual(len(danificados), 3)

        def permissoes(p):
            r = subprocess.run(["icacls", p], capture_output=True, creationflags=subprocess.CREATE_NO_WINDOW)
            return r.stdout.replace(os.path.basename(p).encode(), b"").split()
        for p in [contas.ARQ + ".bak", *danificados]:
            self.assertNotIn(b"dsk_", le(p))  # nunca em texto puro
            self.assertIn(b"blob", le(p))
            self.assertEqual(permissoes(p)[1:], permissoes(contas.ARQ)[1:])
        sessao.sair()
        self.assertEqual(sorted(os.path.basename(p) for p in glob.glob(os.path.join(DADOS, "contas*"))), ["contas.json", "contas.json.bak"])
        self.assertNotIn(b"blob", le(contas.ARQ) + le(contas.ARQ + ".bak"))

    def test_so_a_1ce_encerra_a_sessao(self):
        for resposta in ((403, {}), (401, {"erro": "proxy"}), (400, {}), (502, {}), (0, {}), (403, {"code": "desktop_unavailable"})):
            with self.subTest(resposta=resposta):
                self.api.resposta = resposta
                with self.assertRaises(sv.ErroServico) as e:
                    sessao.token()
                self.assertNotEqual(e.exception.code, 401)
                self.assertEqual(self.guardado(), par(1)["r"])
        self.api.resposta = (401, {"code": "desktop_session_expired"})
        with self.assertRaises(sv.ErroServico) as e:
            sessao.token()
        self.assertEqual(e.exception.code, 401)
        self.assertFalse(sessao.ativa())


class Tela(Base):
    def test_guarda_so_o_que_e_da_janela_e_so_quando_muda(self):
        itens = {"studio-v5": "{}", "studio-exp-fmt": "wav"}
        server._salvar_tela({"n": 3, "itens": itens})
        quando = os.stat(server.TELA).st_mtime_ns
        server._salvar_tela({"n": 4, "itens": itens})
        self.assertEqual(os.stat(server.TELA).st_mtime_ns, quando)
        self.assertEqual(guarda.ler(server.TELA, {}), {"n": 3, "itens": itens})
        for ruim in ({}, {"n": 1, "itens": {"outra": "x"}}, {"n": 1, "itens": {"studio-v5": 1}}, {"n": "1", "itens": {}}, {"n": True, "itens": {}}):
            with self.assertRaises(ValueError):
                server._salvar_tela(ruim)
        poe(server.TELA, b"\0")
        self.assertEqual(guarda.ler(server.TELA, {}, server._tela_ok)["itens"], itens)
        self.assertEqual(avisos(), [("screen", "restored")])


if __name__ == "__main__":
    try:
        unittest.main()
    finally:
        shutil.rmtree(DADOS, ignore_errors=True)
