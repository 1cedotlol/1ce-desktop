# Testes da lista salva da aba Beats (T247): studio/acervo.py e as rotas /api/acervo e /api/acervo?salvo=1.
# As contas são falsas: a 1CE, o Google Drive, o Samply e o Traktrain respondem daqui mesmo, com beats inventados.
# Uma trava derruba qualquer conexão para fora deste PC.
# Rodar: python -I tests/studio_acervo_test.py
import json, os, shutil, socket, sys, tempfile, threading, time, unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="acervo-test-")
PASTAS, NUVEM = os.path.join(DADOS, "beats"), os.path.join(DADOS, "nuvem")
PORTA = 8896
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_PORT=str(PORTA),
                  STUDIO_EXPORT_CONFIG=os.path.join(DADOS, "nao-existe.json"))
for v in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"):
    os.environ.pop(v, None)
os.environ["NO_PROXY"] = "*"
sys.path.insert(0, os.path.join(RAIZ, "studio"))

_conecta = socket.create_connection
def _so_local(endereco, *a, **k):
    assert endereco[0] in ("127.0.0.1", "localhost"), f"tentou sair deste PC: {endereco[0]}"
    return _conecta(endereco, *a, **k)
socket.create_connection = _so_local

import acervo, contas, guarda, server, sessao  # noqa: E402
import biblioteca as bib  # noqa: E402
import servicos as sv  # noqa: E402

SEGREDOS = ("token-de-acesso", "token-de-renovar", "chave-samply", "trk_chave", "ana@exemplo.com", "assinado")


class Contas:
    """Os serviços de mentira. `falha[lugar]` é o erro daquele lugar; `antes[lugar]` roda no meio da leitura dele."""
    def __init__(self):
        link = "https://cdn.exemplo/x.wav?X-Amz-Signature=assinado"
        self.onece = [{"id": 1, "title": "Milk 140 Am", "audio_name": "milk.wav", "audio_file_id": 11, "audio_url": link,
                       "stems_file_id": 12, "track_type": "beat", "created_at": "2026-05-01T10:00:00Z"},
                      {"id": 2, "title": "So na 1CE", "audio_name": "so.wav", "audio_file_id": 21, "track_type": "beat",
                       "created_at": "2026-04-01T10:00:00Z"}]
        self.drive = [{"id": "gd1", "name": "Milk 140 Am.wav", "mimeType": "audio/wav", "modifiedAt": "2026-03-01", "url": link},
                      {"id": "gd2", "name": "So no Drive.mp3", "mimeType": "audio/mpeg", "modifiedAt": "2026-03-02"}]
        self.samply = {"p1": ["Milk 140 Am", "So no Samply"], "p2": ["Outro projeto"]}
        self.traktrain = ["Milk 140 Am", "So no Traktrain"]
        self.falha, self.antes, self.chamadas = {}, {}, []

    def passa(self, lugar):
        self.chamadas.append(lugar)
        if lugar in self.antes:
            self.antes[lugar]()
        if lugar in self.falha:
            raise self.falha[lugar]


C = Contas()


def onece(path, **k):
    if path.startswith("/api/desktop/google-drive"):
        C.passa("drive")
        if path.endswith("/status"):
            return {"connected": True, "account": {"email": "ana@exemplo.com"}, "filesCount": len(C.drive)}
        if k.get("method") == "DELETE":
            return {}
        return {"files": C.drive}
    assert path == "/api/library/files/items", path
    C.passa("onece")
    return {"beats": C.onece}


def samply(path, **k):
    if path == "/projects":
        C.passa("samply")
        return [{"id": p, "name": "Projeto " + p} for p in C.samply]
    pid = path.split("/")[2]
    C.passa("samply/" + pid)
    return [{"id": f"{pid}-{i}", "object": "file", "duration": 9, "name": n + ".wav", "timeCreated": 1700000000,
             "url": "https://s3/x?sig=assinado"} for i, n in enumerate(C.samply[pid])]


def traktrain(token):
    C.passa("traktrain")
    return {"beats": [{"id": str(i), "titulo": n, "status": "published", "bpm": None, "tom": None, "url": "https://t/?k=assinado"}
                      for i, n in enumerate(C.traktrain)], "aviso": None}


sv.onece, sv.samply, sv._tt_ler = onece, samply, traktrain
sessao._post = lambda *a, **k: (200, {})
acervo.projetos.comeca = lambda *a: None  # a checagem dos projetos (T248) olha o FL Studio deste PC: tem teste próprio
CAIU = sv.ErroServico("No connection. Check the internet.", 502)


def entrar(email="ana@exemplo.com"):
    contas.salvar("onece", json.dumps({"a": "token-de-acesso", "r": "token-de-renovar", "ate": time.time() + 9999}),
                  {"modo": "sessao", "email": email})


class Base(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.srv = server.ThreadingHTTPServer(("127.0.0.1", PORTA), server.H)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()

    def setUp(self):
        global C
        C = Contas()
        for p in (PASTAS, NUVEM):
            shutil.rmtree(p, ignore_errors=True)
            os.makedirs(p)
        for s in contas.SERVICOS:
            contas.esquecer(s)
        sv.onece_esquecer()
        sv.traktrain_esquecer()
        server.gdrive_conta.esquecer_cache()
        bib.salvar_config({**bib.config(), "pastas": [PASTAS], "tags": ["@tof"], "drive": []})
        self.beat("Milk 140 Am @tof")
        self.beat("So no PC")
        acervo._apagar()

    def beat(self, nome, raiz=PASTAS):
        os.makedirs(os.path.join(raiz, nome))
        open(os.path.join(raiz, nome, "p.flp"), "wb").close()

    def conectar(self):
        entrar()
        contas.salvar("samply", "chave-samply", {})
        contas.salvar("traktrain", "trk_chave", {})

    def api(self, path, body=None):
        req = Request(f"http://127.0.0.1:{PORTA}{path}", data=None if body is None else json.dumps(body).encode(),
                      headers={"Content-Type": "application/json", "Origin": f"http://127.0.0.1:{PORTA}"})
        try:
            with urlopen(req) as r:
                return json.loads(r.read())
        except HTTPError as e:
            self.fail(f"{path}: {e.code} {e.read()}")

    def ler(self):
        return self.api("/api/acervo")

    def salva(self):
        """A lista salva, conferindo que ela não chamou serviço nenhum."""
        n = len(C.chamadas)
        r = self.api("/api/acervo?salvo=1")
        self.assertEqual(len(C.chamadas), n, "a lista salva não chama a rede")
        return r

    def nomes(self, r):
        return {b["nome"] for b in r["beats"]}


TODOS = {"Milk 140 Am @tof", "So no PC", "So na 1CE", "So no Drive", "So no Samply", "Outro projeto", "So no Traktrain"}


class Salva(Base):
    def test_sem_lista_guardada(self):
        self.conectar()
        self.assertEqual(self.salva(), {"beats": None})
        self.assertEqual(C.chamadas, [])

    def test_guarda_a_lista_pronta_e_devolve_igual(self):
        self.conectar()
        ini = int(time.time())
        r = self.ler()
        self.assertEqual(self.nomes(r), TODOS)
        self.assertIsInstance(r["lido"], int)
        self.assertTrue(ini <= r["lido"] <= time.time())
        self.assertEqual(self.salva(), r)
        self.assertEqual(set(r), {"beats", "fontes", "lido"})

    def test_a_ordem_da_juncao_nao_depende_de_quem_responde_primeiro(self):
        self.conectar()
        for lento in ("onece", "drive", "samply", "traktrain"):
            with self.subTest(lento):
                sv.traktrain_esquecer()
                C.antes = {lento: lambda: time.sleep(0.15)}
                milk = next(b for b in self.ler()["beats"] if b["nome"].startswith("Milk"))
                self.assertEqual([l["tipo"] for l in milk["locais"]], ["pc", "drive", "onece", "samply", "traktrain"])
                self.assertIn("gd=gd1", milk["ouvir_remoto"], "toca do primeiro lugar, sempre o mesmo")

    def test_nada_de_chave_token_email_ou_link_no_arquivo(self):
        self.conectar()
        self.ler()
        with open(acervo.ARQ, encoding="utf-8") as f:
            disco = f.read()
        self.assertIn("So na 1CE", disco)
        for s in (*SEGREDOS, "http"):
            self.assertNotIn(s, disco)

    def test_arquivo_danificado_e_ignorado(self):
        self.conectar()
        self.ler()
        with open(acervo.ARQ, "rb") as f:
            bom = f.read()
        d = json.loads(bom)
        ruins = [b"", bom[:len(bom) // 2], b"\0" * 99, b"[]", b"null", json.dumps({**d, "v": 99}).encode(),
                 json.dumps({**d, "beats": None}).encode(), json.dumps({**d, "cru": {}}).encode(),
                 json.dumps({**d, "cru": {"pc": {}}}).encode(), json.dumps({**d, "cru": {"pc": {"v": [1]}}}).encode()]
        for ruim in ruins:
            with self.subTest(ruim[:40]):
                with open(acervo.ARQ, "wb") as f:
                    f.write(ruim)
                self.assertEqual(self.salva(), {"beats": None})
                self.assertEqual(self.nomes(self.ler()), TODOS)
                self.assertEqual(self.nomes(self.salva()), TODOS)
        self.assertEqual(guarda.danificados(acervo.ARQ), [], "é um cache: não vira aviso de arquivo danificado")

    def test_gravacao_que_falha_nao_estraga_a_lista(self):
        self.conectar()
        antes = self.ler()
        troca, os.replace = os.replace, lambda *a: (_ for _ in ()).throw(PermissionError("ocupado"))
        espera, guarda.ESPERA = guarda.ESPERA, 0.05
        try:
            self.beat("Novo")
            self.assertIn("Novo", self.nomes(self.ler()), "a tela recebe a lista mesmo sem gravar")
        finally:
            os.replace, guarda.ESPERA = troca, espera
        self.assertEqual(self.salva(), antes)
        self.assertEqual(guarda._sobras(acervo.ARQ), [])


class Atualizar(Base):
    def test_le_as_pastas_e_os_servicos_de_novo(self):
        self.conectar()
        self.ler()
        self.beat("Novo no PC")
        C.onece.append({"id": 3, "title": "Novo na 1CE", "track_type": "beat", "created_at": "2026-06-01"})
        C.drive.append({"id": "gd3", "name": "Novo no Drive.wav", "mimeType": "audio/wav"})
        C.samply["p2"].append("Novo no Samply")
        C.chamadas.clear()
        r = self.ler()
        self.assertEqual(self.nomes(r), TODOS | {"Novo no PC", "Novo na 1CE", "Novo no Drive", "Novo no Samply"})
        self.assertNotIn("traktrain", C.chamadas, "o Traktrain guarda a lista dele por 10 minutos: a conta de lá tem um limite")
        shutil.rmtree(os.path.join(PASTAS, "Novo no PC"))
        self.assertNotIn("Novo no PC", self.nomes(self.ler()))

    def test_le_os_lugares_ao_mesmo_tempo(self):
        self.conectar()
        juntos = threading.Barrier(4)  # só abre quando os 4 estiverem lendo; em fila, nunca abriria
        uma = {l: threading.Event() for l in ("onece", "drive", "samply", "traktrain")}

        def chega(l):
            if not uma[l].is_set():
                uma[l].set()
                juntos.wait(10)
        C.antes = {l: lambda l=l: chega(l) for l in uma}
        r = self.ler()
        self.assertEqual([k for k, f in r["fontes"].items() if f.get("erro")], [])
        self.assertFalse(juntos.broken)

    def test_samply_le_no_maximo_4_projetos_por_vez(self):
        self.conectar()
        C.samply = {f"q{i}": [f"Faixa {i}"] for i in range(10)}
        trava, agora, maior = threading.Lock(), [0], [0]

        def entra():
            with trava:
                agora[0] += 1
                maior[0] = max(maior[0], agora[0])
            time.sleep(0.03)
            with trava:
                agora[0] -= 1
        C.antes = {f"samply/q{i}": entra for i in range(10)}
        self.assertEqual(self.ler()["fontes"]["samply"], {"n": 10})
        self.assertEqual(maior[0], 4)

    def test_pedidos_juntos_dividem_uma_leitura(self):
        self.conectar()
        comecou, segue = threading.Event(), threading.Event()
        C.antes = {"onece": lambda: (comecou.set(), segue.wait(10))}
        rs = []
        ts = [threading.Thread(target=lambda: rs.append(self.ler())) for _ in range(5)]
        ts[0].start()
        self.assertTrue(comecou.wait(10))
        for t in ts[1:]:
            t.start()
        time.sleep(0.3)  # os outros 4 já estão na fila
        C.onece.append({"id": 9, "title": "Chegou no meio", "track_type": "beat", "created_at": "2026-06-01"})
        segue.set()
        for t in ts:
            t.join(20)
        self.assertEqual(len(rs), 5)
        self.assertEqual(C.chamadas.count("onece"), 2, "a primeira leitura e mais uma, que serve para os 4 que esperavam")
        self.assertEqual(sum("Chegou no meio" in self.nomes(r) for r in rs), 5)

    def test_tocar_um_beat_nao_espera_a_leitura_das_pastas(self):
        bib.beats(force=True)
        lendo, segue, scan = threading.Event(), threading.Event(), bib.scan
        bib.scan = lambda: (lendo.set(), segue.wait(10), scan())[2]
        try:
            t = threading.Thread(target=self.ler)
            t.start()
            self.assertTrue(lendo.wait(10))
            ini = time.monotonic()
            self.assertEqual(len(bib.beats()), 2)
            self.assertLess(time.monotonic() - ini, 1)
        finally:
            segue.set()
            t.join(20)
            bib.scan = scan


class Falhas(Base):
    def test_lugar_que_falhou_fica_com_os_ultimos_beats(self):
        self.conectar()
        boa = self.ler()
        for lugar in ("onece", "drive", "samply"):
            for erro in (CAIU, KeyError("resposta estranha")):
                with self.subTest(lugar, erro=erro):
                    C.falha = {lugar: erro}
                    for _ in range(2):  # a segunda falha seguida também não apaga
                        r = self.ler()
                        self.assertEqual(r["beats"], boa["beats"])
                        self.assertTrue(r["fontes"][lugar]["erro"])
                        self.assertEqual(r["fontes"][lugar]["n"], boa["fontes"][lugar]["n"])
                        self.assertEqual([k for k, f in r["fontes"].items() if f.get("erro")], [lugar])
                        self.assertEqual(self.salva(), r)
        C.falha = {}
        C.onece.pop()
        r = self.ler()
        self.assertEqual(self.nomes(r), TODOS - {"So na 1CE"}, "voltou: vale a lista de agora")
        self.assertEqual([k for k, f in r["fontes"].items() if f.get("erro")], [])

    def test_sem_internet_nenhuma(self):
        self.conectar()
        boa = self.ler()
        sv.traktrain_esquecer()
        C.falha = {l: CAIU for l in ("onece", "drive", "samply", "traktrain")}
        r = self.ler()
        self.assertEqual(self.nomes(r), self.nomes(boa))
        self.assertEqual({k for k, f in r["fontes"].items() if f.get("erro")}, {"onece", "drive", "samply", "traktrain"})

    def test_primeira_leitura_com_erro(self):
        self.conectar()
        C.falha = {"onece": CAIU}
        r = self.ler()
        self.assertEqual(self.nomes(r), TODOS - {"So na 1CE"})
        self.assertEqual(r["fontes"]["onece"], {"n": 0, "erro": str(CAIU)})

    def test_um_projeto_do_samply_que_nao_abre(self):
        self.conectar()
        boa = self.ler()
        C.falha = {"samply/p2": CAIU}
        C.samply["p1"].append("Nova no p1")
        r = self.ler()
        self.assertEqual(self.nomes(r), self.nomes(boa) | {"Nova no p1"})
        self.assertEqual(r["fontes"]["samply"]["erro"], f"1 project did not load. {CAIU}")
        del C.samply["p2"]  # o projeto saiu do Samply: aí sim as faixas dele somem
        r = self.ler()
        self.assertNotIn("Outro projeto", self.nomes(r))
        self.assertNotIn("erro", r["fontes"]["samply"])

    def test_traktrain_com_erro_nunca_marca_falta(self):
        self.conectar()
        boa = {b["nome"]: (b.get("traktrain") or {}).get("st") for b in self.ler()["beats"]}
        self.assertEqual((boa["Milk 140 Am @tof"], boa["So no PC"]), ("tem", "falta"))
        sv.traktrain_esquecer()
        C.falha = {"traktrain": sv.ErroServico("The list came incomplete.", 502, "traktrain_incomplete")}
        self.beat("Beat novo")
        r = self.ler()
        st = {b["nome"]: (b.get("traktrain") or {}).get("st") for b in r["beats"]}
        self.assertEqual({n for n, s in st.items() if s}, {n for n, s in boa.items() if s == "tem"})
        self.assertEqual(set(st.values()), {"tem", None})
        self.assertIn("So no Traktrain", st)
        self.assertEqual(r["fontes"]["traktrain"], {"n": 2, "completo": False, "erro": "The list came incomplete.",
                                                    "codigo": "traktrain_incomplete"})
        self.assertEqual(self.salva(), r)

    def test_pasta_do_drive_fora_do_ar(self):
        self.beat("So na nuvem", NUVEM)
        bib.salvar_config({**bib.config(), "drive": [NUVEM]})
        r = self.ler()
        self.assertEqual(r["fontes"]["drive"], {"n": 1, "pastas": 1})
        fora = NUVEM + "-fora"
        os.rename(NUVEM, fora)
        try:
            for _ in range(2):
                r = self.ler()
                b = next(b for b in r["beats"] if b["nome"] == "So na nuvem")
                self.assertFalse(b["audio"])
                self.assertEqual(r["fontes"]["drive"], {"n": 1, "pastas": 1, "erro": acervo.DRIVE_FORA})
        finally:
            os.rename(fora, NUVEM)
        self.assertNotIn("erro", self.ler()["fontes"]["drive"])
        self.api("/api/contas/drive", {"pastas": []})
        self.assertNotIn("So na nuvem", self.nomes(self.salva()))


class TrocaDeConta(Base):
    def test_sair_apaga_antes_da_resposta(self):
        self.conectar()
        self.ler()
        self.assertTrue(os.path.exists(acervo.ARQ))
        self.api("/api/contas/onece/sair", {})
        self.assertFalse(os.path.exists(acervo.ARQ))
        self.assertEqual(self.salva(), {"beats": None})

    def test_sessao_encerrada_pela_1ce_apaga(self):
        self.conectar()
        self.ler()
        with sessao._lock:
            sessao._derrubar(sessao._ler())
        self.assertFalse(os.path.exists(acervo.ARQ))

    def test_entrar_com_outra_conta_apaga(self):
        self.conectar()
        self.ler()
        entrar("bia@exemplo.com")
        self.assertFalse(os.path.exists(acervo.ARQ))

    def test_arquivo_de_outra_conta_nao_aparece(self):
        # o app fechou entre a troca da conta e a limpeza, ou o arquivo voltou de um backup
        self.conectar()
        self.ler()
        with open(acervo.ARQ, "rb") as f:
            da_ana = f.read()
        entrar("bia@exemplo.com")
        with open(acervo.ARQ, "wb") as f:
            f.write(da_ana)
        self.assertEqual(self.salva(), {"beats": None})
        C.falha = {"onece": CAIU}
        self.assertNotIn("So na 1CE", self.nomes(self.ler()), "nem com erro a lista da outra conta volta")

    def test_desconectar_tira_so_os_itens_do_servico(self):
        casos = [("/api/contas/samply/sair", {"So no Samply", "Outro projeto"}, "samply"),
                 ("/api/contas/traktrain/sair", {"So no Traktrain"}, "traktrain"),
                 ("/api/gdrive/desconectar", {"So no Drive"}, "drive"), ("/api/contas/drive/sair", {"So no Drive"}, "drive")]
        for rota, somem, fonte in casos:
            with self.subTest(rota):
                self.conectar()
                lido = self.ler()["lido"]
                self.api(rota, {})
                r = self.salva()
                self.assertEqual(self.nomes(r), TODOS - somem)
                self.assertNotIn(fonte, r["fontes"])
                self.assertEqual(r["lido"], lido)
                with open(acervo.ARQ, encoding="utf-8") as f:
                    disco = f.read()
                for n in somem:
                    self.assertNotIn(n, disco)
                if fonte == "traktrain":
                    self.assertFalse(any(b.get("traktrain") for b in r["beats"]))

    def test_esquecer_um_arquivo_do_drive(self):
        self.conectar()
        self.ler()
        original = server.gdrive_conta.esquecer
        server.gdrive_conta.esquecer = lambda fid: None
        try:
            self.api("/api/gdrive/esquecer", {"id": "gd2"})
        finally:
            server.gdrive_conta.esquecer = original
        r = self.salva()
        self.assertEqual(self.nomes(r), TODOS - {"So no Drive"})
        self.assertEqual(r["fontes"]["drive"]["arquivos"], 1)

    def test_leitura_em_andamento_nao_grava_a_conta_que_saiu(self):
        casos = [("/api/contas/onece/sair", {"So na 1CE", "So no Drive"}), ("/api/contas/samply/sair", {"So no Samply"}),
                 ("/api/contas/traktrain/sair", {"So no Traktrain"})]
        for rota, somem in casos:
            with self.subTest(rota):
                self.conectar()
                sv.traktrain_esquecer()
                lugar = {"onece": "samply/p1", "samply": "onece", "traktrain": "onece"}[rota.split("/")[3]]
                no_meio, segue, rs = threading.Event(), threading.Event(), []
                C.antes = {lugar: lambda: (no_meio.set(), segue.wait(10))}
                t = threading.Thread(target=lambda: rs.append(self.ler()))
                t.start()
                self.assertTrue(no_meio.wait(10))
                self.api(rota, {})  # responde sem esperar a leitura
                self.assertTrue(t.is_alive())
                segue.set()
                t.join(20)
                for r in (rs[0], self.salva()):
                    self.assertFalse(somem & self.nomes(r))
                self.assertTrue(r["beats"])

    def test_lista_da_1ce_lida_pela_conta_antiga_nao_fica_em_cache(self):
        entrar()
        C.antes = {"onece": lambda: sv.onece_esquecer()}  # a conta saiu no meio da leitura
        self.assertEqual(len(sv.onece_beats()), 2)
        self.assertIsNone(sv._itens["v"])


if __name__ == "__main__":
    try:
        unittest.main(verbosity=1)
    finally:
        shutil.rmtree(DADOS, ignore_errors=True)
