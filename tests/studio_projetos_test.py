# Testes de studio/projetos.py (T248): quais beats conseguem exportar stems, lendo o .flp sem abrir o FL Studio.
# Tudo é inventado numa pasta temporária: os projetos, o FL Studio, a lista de plugins dele e os exports já feitos.
# Rodar: python -I tests/studio_projetos_test.py
import hashlib, json, os, random, shutil, socket, struct, sys, tempfile, threading, time, unittest, uuid
from unittest import mock
from urllib.request import urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="projetos-test-")
PC, BEATS = os.path.join(DADOS, "pc"), os.path.join(DADOS, "pc", "beats")
FEITOS = os.path.join(DADOS, "export-results.jsonl")
PORTA = 8895
os.environ.update(STUDIO_DADOS=os.path.join(DADOS, "dados"), STUDIO_MIDIA=os.path.join(DADOS, "midia"), STUDIO_PORT=str(PORTA),
                  STUDIO_EXPORT_CONFIG=os.path.join(DADOS, "nao-existe.json"), STUDIO_EXPORTS_FEITOS=FEITOS)
os.environ["NO_PROXY"] = "*"
sys.path.insert(0, os.path.join(RAIZ, "studio"))

_conecta = socket.create_connection
def _so_local(endereco, *a, **k):
    assert endereco[0] in ("127.0.0.1", "localhost"), f"tentou sair deste PC: {endereco[0]}"
    return _conecta(endereco, *a, **k)
socket.create_connection = _so_local

import acervo, contas, guarda, server, sessao, stems  # noqa: E402
import biblioteca as bib  # noqa: E402
import projetos as P  # noqa: E402
import servicos as sv  # noqa: E402

FL = {"versao": 24, "fabrica": os.path.join(PC, "fl"), "usuario": os.path.join(PC, "usuario"), "busca": [os.path.join(PC, "kits")]}
SERUM, KEYS = uuid.UUID("56535458-6673-5873-6572-756d00000000"), uuid.UUID("11111111-2222-3333-4444-555555555555")


# ---------- um .flp de mentira ----------
def ev(n, v):
    if n < 192:
        return bytes([n]) + int(v).to_bytes(1 << (n >> 6), "little")
    t, tam = len(v), b""
    while True:
        tam += bytes([t & 127 | (128 if t > 127 else 0)])
        t >>= 7
        if not t:
            return bytes([n]) + tam + v


def txt(s):
    return (s + "\0").encode("utf-16-le")


def canal(tipo, sample=None, nome="Kick"):
    """0: sampler, 4: clipe de áudio. `nome` é o que o usuário vê no canal."""
    return ev(64, 0) + ev(21, tipo) + ev(201, txt("")) + ev(203, txt(nome)) + (b"" if sample is None else ev(196, txt(sample)))


def vst(nome, guid=None, magic=None, arq="C:\\outro pc\\x.dll", visto="Lead"):
    r = [(54, nome.encode()), (55, arq.encode()), (53, b"estado do som" * 20)]
    r += [(52, guid.bytes_le)] if guid else []
    r += [(51, struct.pack("<I", magic) + b"\0" * 12)] if magic else []
    return ev(201, txt("Fruity Wrapper")) + ev(203, txt(visto)) + ev(213, struct.pack("<I", 10) + b"".join(
        struct.pack("<IQ", k, len(v)) + v for k, v in r))


def nativo(nome, estado=b"\1\2\3\4"):
    return ev(201, txt(nome)) + ev(203, txt("Meu som")) + ev(213, estado)


def flp(*eventos, fl="24.1.1.4285", pasta=None):
    corpo = ev(199, fl.encode() + b"\0") + (ev(202, txt(pasta)) if pasta else b"") + b"".join(eventos)
    return b"FLhd" + struct.pack("<IHHH", 6, 0, 1, 96) + b"FLdt" + struct.pack("<I", len(corpo)) + corpo


def poe(caminho, conteudo=b"x"):
    os.makedirs(os.path.dirname(caminho), exist_ok=True)
    with open(caminho, "wb") as f:
        f.write(conteudo)
    return caminho


class Base(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        for p in (PC, bib.DADOS):
            shutil.rmtree(p, ignore_errors=True)
        for p in (BEATS, FL["busca"][0], os.path.join(FL["fabrica"], "Data", "Patches")):
            os.makedirs(p)
        if os.path.exists(FEITOS):
            os.remove(FEITOS)
        for g in ("Generators\\Sytrus", "Generators\\Patcher", "Generators\\Slicex", "Effects\\Edison"):
            os.makedirs(os.path.join(FL["fabrica"], "Plugins", "Fruity", g))
        self.kick = poe(os.path.join(PC, "sons", "kick.wav"))
        self.dll = poe(os.path.join(PC, "vst", "Serum2.vst3"))
        self.lista(("Serum 2", self.dll, {"guid": SERUM}))
        self.troca(P, "onde_fl", lambda: FL)

    def troca(self, alvo, nome, novo):
        m = mock.patch.object(alvo, nome, novo)
        self.addCleanup(m.stop)
        return m.start()

    def lista(self, *plugins):
        """A lista que o FL mantém: (nome, arquivo, {guid, magic, bits}) de cada plugin."""
        base = os.path.join(FL["usuario"], "Presets", "Plugin database", "Installed")
        shutil.rmtree(base, ignore_errors=True)
        for i, (nome, arq, x) in enumerate(plugins):
            guid = "{%s}" % str(x["guid"]).upper() if x.get("guid") else ""
            poe(os.path.join(base, "Generators", "VST3", f"p{i}.nfo"), "\r\n".join([
                "ps_name=" + nome, "ps_files=1", "ps_file_name_0=" + nome, "ps_file_filename_0=" + arq,
                f"ps_file_bitsize_0={x.get('bits', 64)}", "ps_file_guid_0=" + guid,
                f"ps_file_magic_0={x.get('magic', 0)}"]).encode("utf-8"))

    def projeto(self, *eventos, nome="Milk 140 Am", **k):
        return poe(os.path.join(BEATS, nome, "p.flp"), flp(*eventos, **k))

    def ve(self, *eventos, **k):
        """(st ou motivo, plugins, samples) de um projeto com estes eventos."""
        p = self.projeto(*eventos, **k)
        x = P.responder(p, P.ler(p), os.path.dirname(p), P.Ambiente(), P._feitos())
        self.assertEqual(x["st"] is None, x["motivo"] is not None)
        return x["st"] or x["motivo"], x["plugins"], x["samples"]


class Leitura(Base):
    def test_le_o_que_o_projeto_usa_e_nao_o_nome_do_canal(self):
        p = self.projeto(canal(0, self.kick, "Kick do Ze"), vst("Serum2", SERUM, visto="Pad bonito"), nativo("Sytrus"),
                         pasta="D:\\antiga\\")
        l = P.ler(p)
        self.assertEqual((l["fl"], l["pasta"], l["samples"], l["nativos"]), ("24.1.1.4285", "D:\\antiga\\", [self.kick], ["Sytrus"]))
        self.assertEqual([(v["nome"], v["ids"]) for v in l["vst"]], [("Serum2", [str(SERUM)])])
        for nome in ("Kick do Ze", "Pad bonito", "Meu som"):
            self.assertNotIn(nome, json.dumps(l))

    def test_projeto_cortado_ou_estragado_nao_vira_resposta(self):
        inteiro = flp(canal(0, self.kick), vst("Serum2", SERUM), nativo("Slicex", b"C:\\a b\\x.wav"), canal(4, ""))
        alvo = os.path.join(PC, "x.flp")
        for n in range(0, len(inteiro), 31):
            with self.assertRaises((ValueError, IndexError), msg=n):
                P.ler(poe(alvo, inteiro[:n]))
        r = random.Random(7)
        for _ in range(150):
            b = bytearray(inteiro)
            for _ in range(3):
                b[r.randrange(len(b))] = r.randrange(256)
            try:
                P.ler(poe(alvo, bytes(b)))
            except (ValueError, IndexError):
                pass

    def test_versao_de_um_programa_de_verdade(self):
        self.assertEqual(P._versao_exe(sys.executable), sys.version_info[0])
        self.assertIsNone(P._versao_exe(self.kick))


class Samples(Base):
    def test_cada_lugar_em_que_o_sample_pode_estar(self):
        poe(os.path.join(FL["fabrica"], "Data", "Patches", "Packs", "808.wav"))
        poe(os.path.join(FL["usuario"], "Audio", "voz.wav"))
        poe(os.path.join(FL["usuario"], "Projects", "x", "Audio", "gravado.wav"))
        poe(os.path.join(BEATS, "Milk 140 Am", "perto.wav"))
        for s in (self.kick, "%FLStudioFactoryData%\\Data\\Patches\\Packs\\808.wav", "Packs\\808.wav", "perto.wav",
                  "%FLStudioUserData%\\Audio\\voz.wav", "Audio\\gravado.wav"):
            self.assertEqual(self.ve(canal(0, s), pasta="%FLStudioUserData%\\Projects\\x\\"), ("provavel", [], []), s)

    def test_sumiu_de_todo_lugar(self):
        self.assertEqual(self.ve(canal(0, self.kick), canal(0, "D:\\kits\\Snare.wav"), canal(4, "D:\\kits\\Snare.wav")),
                         ("falta", [], ["Snare.wav"]))
        self.assertEqual(self.ve(canal(0, "%FLStudioUserData%\\Audio\\voz.wav")), ("falta", [], ["voz.wav"]))

    def test_mesmo_nome_em_outro_lugar_e_duvida(self):
        caso = canal(0, "D:\\kits\\Snare.wav")
        outro = poe(os.path.join(BEATS, "Milk 140 Am", "Audio", "SNARE.wav"))
        self.assertEqual(self.ve(caso), ("duvida", [], ["Snare.wav"]))
        os.remove(outro)
        poe(os.path.join(FL["busca"][0], "kit", "snare.WAV"))
        self.assertEqual(self.ve(caso), ("duvida", [], ["Snare.wav"]))
        # com outro som que falta com certeza, vale o certo
        self.assertEqual(self.ve(caso, canal(0, "D:\\kits\\hat.wav")), ("falta", [], ["hat.wav"]))

    def test_clipe_sem_caminho_falta_sem_nome_e_sampler_vazio_nao(self):
        self.assertEqual(self.ve(canal(4, "")), ("falta", [], []))
        self.assertEqual(self.ve(canal(0, "")), ("provavel", [], []))

    def test_sem_o_fl_studio_do_export_nao_garante(self):
        self.troca(P, "onde_fl", lambda: {**FL, "versao": None, "fabrica": None})
        self.assertEqual(self.ve(canal(0, self.kick)), ("duvida", [], []))
        self.assertEqual(self.ve(canal(0, "%FLStudioFactoryData%\\x.wav")), ("duvida", [], ["x.wav"]))

    def test_projeto_de_um_fl_mais_novo_e_duvida(self):
        self.assertEqual(self.ve(canal(0, self.kick), fl="26.0.1.1"), ("duvida", [], []))
        self.assertEqual(self.ve(canal(0, self.kick), fl="21.0.3.3517"), ("provavel", [], []))


class Plugins(Base):
    def test_acha_pela_identidade_mesmo_com_outro_nome_e_outra_pasta(self):
        self.assertEqual(self.ve(vst("Serum2", SERUM)), ("provavel", [], []))
        self.lista(("Keyz", self.dll, {"magic": 1700}))
        self.assertEqual(self.ve(vst("Keys VST2", magic=1700)), ("provavel", [], []))

    def test_fora_da_lista_falta(self):
        self.assertEqual(self.ve(vst("Keys", KEYS), vst("Serum2", SERUM)), ("falta", ["Keys"], []))

    def test_removido_depois_continua_na_lista_do_fl_mas_falta(self):
        os.remove(self.dll)
        self.assertEqual(self.ve(vst("Serum2", SERUM)), ("falta", ["Serum2"], []))

    def test_na_duvida_diz_qual_plugin(self):
        self.lista(("Serum 2", self.dll, {"guid": SERUM, "bits": 32}))
        self.assertEqual(self.ve(vst("Serum2", SERUM)), ("duvida", ["Serum2"], []), "só existe em 32 bits")
        self.assertEqual(self.ve(vst("Serum 2", KEYS)), ("duvida", ["Serum 2"], []), "mesmo nome, outra identidade")
        self.assertEqual(self.ve(vst("Keys", KEYS, arq=self.kick)), ("duvida", ["Keys"], []), "existe, mas fora da lista")
        self.assertEqual(self.ve(ev(201, txt("Fruity Wrapper")) + ev(213, b"\1\0\0\0")), ("duvida", [], []), "não diz quem é")
        self.assertEqual(self.ve(nativo("Patcher")), ("duvida", ["Patcher"], []), "leva outros plugins dentro")
        self.assertEqual(self.ve(nativo("Inventado")), ("duvida", ["Inventado"], []), "o FL não tem este")
        self.lista(("Serum 2", self.dll, {"guid": SERUM, "bits": 32}), ("Serum 2", self.dll, {"guid": SERUM}))
        self.assertEqual(self.ve(vst("Serum2", SERUM)), ("provavel", [], []), "em 32 e em 64 bits")

    def test_sem_a_lista_do_fl(self):
        self.lista()
        self.assertEqual(self.ve(vst("Serum2", SERUM)), ("sem_lista_plugins", [], []))
        self.assertEqual(self.ve(vst("Serum2", SERUM), canal(0, "D:\\sumiu.wav")), ("falta", [], ["sumiu.wav"]))
        self.assertEqual(self.ve(nativo("Sytrus"), canal(0, self.kick)), ("provavel", [], []), "não precisa da lista")

    def test_audio_dentro_de_um_plugin_do_fl(self):
        for estado in (b"\0\1" * 900 + "D:\\sumiu\\loop é.wav".encode("utf-16-le") + b"\0\0" + b"\7" * 900,
                       b"\0\1" * 901 + b"D:\\sumiu\\loop.wav\0" + b"\7" * 900):
            self.assertEqual(self.ve(nativo("Slicex", estado))[0], "duvida")
            self.assertEqual(self.ve(nativo("Edison", estado))[0], "provavel", "o Edison leva uma cópia do áudio")
        self.assertEqual(self.ve(nativo("Slicex", b"\1" * 99 + self.kick.encode() + b"\0")), ("provavel", [], []))


class JaExportado(Base):
    def feito(self, arq, *, stems=True, falta=None, em=None):
        with open(arq, "rb") as f:
            b = f.read()
        with open(FEITOS, "a", encoding="utf-8") as f:
            f.write(json.dumps({"at": em or int(time.time()), "bytes": len(b), "sha256": hashlib.sha256(b).hexdigest(), "stems": stems,
                                "incomplete": falta is not None, "missing": falta}) + "\n")

    def test_exportou_inteiro(self):
        caso = (canal(0, self.kick), vst("Serum2", SERUM))
        self.feito(self.projeto(*caso))
        self.assertEqual(self.ve(*caso), ("confirmado", [], []))
        self.assertEqual(self.ve(*caso, nativo("Sytrus")), ("provavel", [], []), "o projeto mudou depois")
        os.remove(self.kick)
        self.assertEqual(self.ve(*caso), ("falta", [], ["kick.wav"]), "sumiu depois do export")

    def test_so_o_audio_sem_stems_tira_a_duvida_mas_nao_confirma(self):
        self.feito(self.projeto(nativo("Patcher")), stems=False)
        self.assertEqual(self.ve(nativo("Patcher")), ("provavel", [], []))

    def test_exportou_faltando_vale_ate_o_projeto_ou_o_pc_mudar(self):
        caso = (canal(0, self.kick), vst("Serum2", SERUM))
        antes = int(time.time()) - 9999
        depois = int(time.time()) + 9999
        p = self.projeto(*caso)
        self.feito(p)
        self.feito(p, falta={"plugins": ["Serum2"], "samples": [], "more": 0}, em=depois)
        self.assertEqual(self.ve(*caso), ("falta", ["Serum2"], []), "vale o último export")
        self.feito(p, falta={"plugins": ["Serum2"], "samples": ["kick.wav"], "more": 0}, em=antes)
        self.assertEqual(self.ve(*caso), ("provavel", [], []), "o plugin foi instalado depois e o sample voltou")
        self.feito(p, falta={"plugins": [], "samples": ["outro.wav"], "more": 0})
        self.assertEqual(self.ve(*caso), ("falta", [], ["outro.wav"]))
        self.feito(p, falta={"plugins": [], "samples": [], "more": 1})
        self.assertEqual(self.ve(*caso), ("falta", [], []), "faltou algo que ninguém conseguiu ler")

    def test_linha_cortada_nao_estraga_as_outras(self):
        p = self.projeto(canal(0, self.kick))
        with open(FEITOS, "w", encoding="utf-8") as f:
            f.write('{"at": 1, "bytes": 12\n[]\n"x"\n\n{"bytes": [1], "sha256": "a", "incomplete": false, "stems": true}\n')
        self.feito(p)
        self.assertEqual(self.ve(canal(0, self.kick)), ("confirmado", [], []))


class NaLista(Base):
    """Pela rota que a tela usa. A 1CE é falsa."""
    @classmethod
    def setUpClass(cls):
        cls.srv = server.ThreadingHTTPServer(("127.0.0.1", PORTA), server.H)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()

    def setUp(self):
        super().setUp()
        self.onece = []
        self.troca(sv, "onece_beats", lambda **k: self.onece)
        self.troca(sessao, "_post", lambda *a, **k: (200, {}))
        self.troca(server.gdrive_conta, "status", lambda **k: {"conectado": False})
        contas.esquecer("onece")
        bib.salvar_config({**bib.config(), "pastas": [BEATS], "tags": [], "drive": []})
        P._lidos = P._no_disco = P._passe = None
        self.addCleanup(self.fim)

    def entrar(self):
        contas.salvar("onece", json.dumps({"a": "a", "r": "r", "ate": time.time() + 9999}), {"modo": "sessao", "email": "ana@exemplo.com"})

    def api(self, p):
        with urlopen(f"http://127.0.0.1:{PORTA}{p}") as r:
            return json.loads(r.read())

    def fim(self):
        ate = time.time() + 20
        while P._passe and not P.terminou():
            self.assertLess(time.time(), ate, "a checagem não acabou")
            time.sleep(0.005)
        with acervo._arq:
            pass  # quem termina ainda grava a lista

    def sts(self):
        """{nome do beat: stems_st} depois da checagem, do jeito que a tela monta: a lista e o que chega por /stems."""
        r = self.api("/api/acervo")
        self.fim()
        x = self.api("/api/acervo/stems")
        self.assertEqual(x["verificando"], 0)
        return {b["nome"]: x["stems"].get(b["id"], b["stems_st"]) for b in r["beats"]}

    def test_a_lista_nao_espera_e_as_respostas_chegam_depois(self):
        self.projeto(canal(0, self.kick), nome="bom")
        self.projeto(vst("Keys", KEYS), nome="ruim")
        segura, le = threading.Event(), P.ler
        self.addCleanup(segura.set)
        self.troca(P, "ler", lambda p: (segura.wait(20), le(p))[1])
        r = self.api("/api/acervo")
        self.assertEqual({b["stems_st"]["motivo"] for b in r["beats"]}, {"verificando"})
        self.assertEqual(self.api("/api/acervo/stems"), {"stems": {}, "verificando": 2})
        self.assertEqual({b["stems_st"]["motivo"] for b in self.api("/api/acervo?salvo=1")["beats"]}, {"verificando"})
        segura.set()
        self.fim()
        x = self.api("/api/acervo/stems")
        base = {"onde": [], "voto": None, "samples": []}
        ids = {b["nome"]: b["id"] for b in r["beats"]}
        self.assertEqual(x, {"verificando": 0, "stems": {
            ids["bom"]: {**base, "st": "provavel", "plugins": [], "motivo": None},
            ids["ruim"]: {**base, "st": "falta", "plugins": ["Keys"], "motivo": None}}})
        salva = self.api("/api/acervo?salvo=1")
        self.assertEqual({b["id"]: b["stems_st"] for b in salva["beats"]}, x["stems"], "a lista salva ficou com as respostas")
        self.assertEqual(salva["lido"], r["lido"])

    def test_so_le_de_novo_o_projeto_que_mudou_mas_procura_os_sons_sempre(self):
        a = self.projeto(canal(0, self.kick), nome="a")
        self.projeto(canal(0, self.kick), vst("Serum2", SERUM), nome="b")
        lidos, le = [], P.ler
        self.troca(P, "ler", lambda p: (lidos.append(os.path.basename(os.path.dirname(p))), le(p))[1])
        st = lambda: {k: (x["st"], *x["plugins"], *x["samples"]) for k, x in self.sts().items()}
        self.assertEqual(st(), {"a": ("provavel",), "b": ("provavel",)})
        self.assertEqual(sorted(lidos), ["a", "b"])
        P._lidos = None  # o app fechou e abriu: vale o que está no disco
        os.remove(self.kick)
        self.assertEqual(st(), {"a": ("falta", "kick.wav"), "b": ("falta", "kick.wav")})
        poe(self.kick)
        self.lista(("Outro", self.dll, {"guid": KEYS}))
        self.assertEqual(st(), {"a": ("provavel",), "b": ("falta", "Serum2")})
        self.assertEqual(len(lidos), 2, "nenhum projeto foi lido de novo")
        poe(a, flp(canal(0, "D:\\sumiu.wav")))
        self.assertEqual(st()["a"], ("falta", "sumiu.wav"))
        self.assertEqual(lidos[2:], ["a"])
        P._lidos = None
        with open(P.CACHE, "wb") as f:
            f.write(b'{"v": 1, "p": {"cort')
        self.assertEqual(st()["a"], ("falta", "sumiu.wav"), "um cache estragado é refeito")

    def test_cada_motivo_e_quem_ja_tem_stems(self):
        poe(os.path.join(BEATS, "ilegivel", "p.flp"), b"isto nao e um projeto")
        for n in ("p.flp", "p2.flp"):
            poe(os.path.join(BEATS, "dois", n), flp(canal(0, self.kick)))
        for n in ("pc", "votado", "recusado", "nos dois"):
            self.projeto(canal(0, "D:\\sumiu.wav"), nome=n)
            for s in ("kick.wav", "clap.wav"):
                poe(os.path.join(BEATS, n, "stems", s))
        self.projeto(canal(0, "D:\\sumiu.wav"), nome="la")
        beat = lambda i, nome, s: {"id": i, "title": nome, "audio_name": nome + ".wav", "audio_file_id": i, "stems_file_id": s,
                                   "track_type": "beat", "created_at": "2026-05-01"}
        self.onece = [beat(1, "so na 1CE", None), beat(2, "la", 5), beat(3, "nos dois", 6)]
        self.entrar()
        ids = {b["nome"]: b["id"] for b in bib.beats(force=True).values()}
        guarda.gravar(stems.VOTOS, {ids["votado"]: {"v": "ok"}, ids["recusado"]: {"v": "no"}, ids["la"]: {"v": "no"}})
        lidos, le = [], P.ler
        self.troca(P, "ler", lambda p: (lidos.append(os.path.basename(os.path.dirname(p))), le(p))[1])
        st = {k: (x["st"], x["motivo"], x["onde"], x["voto"]) for k, x in self.sts().items()}
        self.assertEqual(st, {
            "ilegivel": (None, "ilegivel", [], None), "dois": (None, "varios_flp", [], None),
            "so na 1CE": (None, "sem_projeto", [], None), "pc": ("tem", None, ["pc"], None),
            "votado": ("tem", None, ["pc"], "ok"), "recusado": ("tem", None, ["pc"], "no"),
            "nos dois": ("tem", None, ["pc", "onece"], None), "la": ("tem", None, ["onece"], None)})
        self.assertEqual(sorted(lidos), ["ilegivel", "la"], "quem já tem stems neste PC não precisa ser lido")

    def test_varias_copias_do_mesmo_beat(self):
        self.projeto(canal(0, self.kick), nome="1\\igual")
        self.projeto(canal(0, "D:\\sumiu.wav"), nome="2\\igual")
        self.projeto(canal(0, "D:\\sumiu.wav"), nome="1\\falta")
        self.projeto(canal(0, "D:\\sumiu.wav"), nome="2\\falta")
        self.projeto(canal(0, "D:\\sumiu.wav"), nome="1\\talvez")
        self.projeto(nativo("Patcher"), nome="2\\talvez")
        st = {k: x["st"] or x["motivo"] for k, x in self.sts().items()}
        self.assertEqual(st, {"igual": "provavel", "falta": "falta", "talvez": "duvida"})

    def test_uma_leitura_nova_abandona_a_checagem_anterior(self):
        for n in "abc":
            self.projeto(canal(0, self.kick), nome=n)
        entrou, segura, le, vezes = threading.Event(), threading.Event(), P.ler, []
        self.addCleanup(segura.set)
        def ler(p):
            vezes.append(p)
            if len(vezes) == 1:
                entrou.set()
                segura.wait(20)
            return le(p)
        self.troca(P, "ler", ler)
        self.api("/api/acervo")
        entrou.wait(20)
        velho = P._passe
        self.assertEqual(set(self.sts()), {"a", "b", "c"})
        segura.set()
        time.sleep(0.1)
        self.assertLessEqual(len(velho.prontos), 1, "a anterior parou no projeto em que estava")
        self.assertEqual(len(vezes), 4, "os três e o que a anterior já tinha começado")
        self.assertEqual(set(bib.ler_json(P.CACHE, {})["p"]), set(vezes), "o que foi lido ficou guardado")

    def test_sair_da_conta_no_meio_nao_traz_a_lista_de_volta(self):
        self.projeto(canal(0, self.kick), nome="a")
        self.entrar()
        segura, le = threading.Event(), P.ler
        self.addCleanup(segura.set)
        self.troca(P, "ler", lambda p: (segura.wait(20), le(p))[1])
        self.api("/api/acervo")
        self.assertTrue(os.path.exists(acervo.ARQ))
        contas.esquecer("onece")
        segura.set()
        self.fim()
        self.assertFalse(os.path.exists(acervo.ARQ))

    def test_erro_na_checagem_nao_deixa_ninguem_esperando(self):
        self.projeto(canal(0, self.kick), nome="a")
        def quebra():
            raise RuntimeError("quebrou")
        self.troca(P, "onde_fl", quebra)
        with mock.patch("sys.stderr"):
            self.assertEqual(self.sts()["a"]["motivo"], "ilegivel")

    def test_nada_muda_nas_pastas_do_usuario(self):
        self.projeto(canal(0, self.kick), vst("Serum2", SERUM), nome="a")
        def foto():
            arqs = [os.path.join(d, f) for d, _, fs in os.walk(PC) for f in fs]
            return {a: (os.path.getsize(a), os.stat(a).st_mtime_ns) for a in arqs}
        antes = foto()
        self.sts()
        self.assertEqual(foto(), antes)


def tearDownModule():
    shutil.rmtree(DADOS, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
