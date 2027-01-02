# Testes do Traktrain na aba Beats: a leitura da lista (studio/servicos.py), a comparação (studio/acervo.py) e as rotas.
# O Traktrain é um servidor simulado neste PC, com faixas inventadas. Uma trava derruba qualquer conexão para fora.
# O formato de verdade da resposta não está na documentação deles: aqui são testadas as variações que o app aceita.
# Rodar: python -I tests/studio_traktrain_test.py
import json, os, re, shutil, socket, sys, tempfile, threading, time, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request, urlopen

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="traktrain-test-")
PASTAS = os.path.join(DADOS, "beats")
PORTA = 8898
os.makedirs(PASTAS)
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

import acervo, contas, server  # noqa: E402
import biblioteca as bib  # noqa: E402
import servicos as sv  # noqa: E402

CHAVE = "trk_live_" + "x" * 24
acervo.projetos.comeca = lambda *a: None  # a checagem dos projetos (T248) olha o FL Studio deste PC: tem teste próprio
STATUS = {"type": "string", "enum": ["published", "draft", "private", "unlisted"]}


def texto(*caminho):
    with open(os.path.join(*caminho), encoding="utf-8", errors="replace") as f:
        return f.read()


def faixa(i, titulo, status="published", **k):
    return {"id": i, "title": titulo, "status": status, **k}


class Falso:
    """O Traktrain de mentira. Cada teste muda só o que interessa."""
    def __init__(self):
        self.faixas = []
        self.esquema = {"page": {"type": "integer", "default": 1}, "perPage": {"type": "integer", "maximum": 100}}
        self.maximo = 100  # o servidor pode mandar menos do que foi pedido
        self.sse = self.texto = False
        self.forma = lambda itens, total, pagina, fim: {"tracks": itens, "total": total, "page": pagina}
        self.falha = None  # função(chamada n, método, args) -> (http, corpo, cabeçalhos), {"result": ...} ou None
        self.primeira = 1  # conta as páginas de 0 ou de 1
        self.chamadas, self.cabecalhos = [], []

    def nomes(self):
        return [c[1] for c in self.chamadas if c[0] == "tools/call"]

    def lista(self, a):
        assert set(a) <= {"searchQuery", "page", "perPage", "compact", "sortBy", "status", "drumKit"}, a
        fs = [f for f in self.faixas if a.get("status") in (None, "all", f.get("status"))]
        if a.get("drumKit") is False:
            fs = [f for f in fs if not f.get("drumKit")]
        if "compact" in self.esquema and a.get("compact") is not False:
            fs = [{k: v for k, v in f.items() if k != "status"} for f in fs]
        n, p = min(a.get("perPage", 20), self.maximo), a.get("page", self.primeira)
        ini = (p - self.primeira) * n
        return self.forma(fs[ini:ini + n], len(fs), p, ini + n >= len(fs))


F = Falso()


class Mcp(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _manda(self, http, corpo, tipo="application/json", extra=None):
        self.send_response(http)
        self.send_header("Content-Type", tipo)
        self.send_header("Content-Length", str(len(corpo)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(corpo)

    def do_GET(self):
        F.chamadas.append(("GET", self.path))
        self._manda(200, b"{}")

    def do_POST(self):
        m = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        metodo, args = m["method"], (m.get("params") or {}).get("arguments")
        F.chamadas.append((metodo, (m.get("params") or {}).get("name"), args))
        F.cabecalhos.append(dict(self.headers))
        if self.headers.get("Authorization") != "Bearer " + CHAVE:
            return self._manda(401, b'{"error":"UNAUTHORIZED","message":"Invalid API key","hint":"x"}')
        r = F.falha(len(F.chamadas), metodo, args) if F.falha else None
        if isinstance(r, tuple):
            return self._manda(r[0], json.dumps(r[1]).encode(), extra=r[2] if len(r) > 2 else None)
        if "id" not in m:
            return self._manda(202, b"")
        if r is None:
            if metodo == "initialize":
                r = {"result": {"protocolVersion": "2025-03-26", "capabilities": {}, "serverInfo": {"name": "falso"}}}
            elif metodo == "tools/list":
                assert self.headers.get("Mcp-Session-Id") == "sessao-1"
                r = {"result": {"tools": [{"name": "tracks_create", "inputSchema": {}},
                                          {"name": "tracks_list", "inputSchema": {"type": "object", "properties": F.esquema}}]}}
            else:
                d = F.lista(args)
                r = {"result": {"content": [{"type": "text", "text": json.dumps(d)}],
                                **({} if F.texto else {"structuredContent": d})}}
        corpo = json.dumps({"jsonrpc": "2.0", "id": m["id"], **r})
        extra = {"Mcp-Session-Id": "sessao-1"} if metodo == "initialize" else None
        if F.sse:
            aviso = json.dumps({"jsonrpc": "2.0", "method": "notifications/message", "params": {}})
            return self._manda(200, f": oi\r\n\r\nevent: message\r\ndata: {aviso}\r\n\r\ndata: {corpo}\r\n\r\n".encode(),
                               "text/event-stream", extra)
        self._manda(200, corpo.encode(), extra=extra)


MCP = ThreadingHTTPServer(("127.0.0.1", 0), Mcp)
threading.Thread(target=MCP.serve_forever, daemon=True).start()
OFICIAL = sv.TRAKTRAIN
sv.TRAKTRAIN = f"http://127.0.0.1:{MCP.server_port}/mcp/v1"


class Base(unittest.TestCase):
    def setUp(self):
        global F
        F = Falso()
        sv.traktrain_esquecer()
        sv._tt["pausa"] = (None, 0)
        contas.esquecer("traktrain")

    def ler(self):
        return sv.traktrain_beats(CHAVE)["beats"]

    def erro(self, codigo, fn=None):
        with self.assertRaises(sv.ErroServico) as c:
            (fn or self.ler)()
        self.assertEqual(c.exception.codigo, codigo)
        self.assertNotIn(CHAVE, str(c.exception))
        return str(c.exception)


class Leitura(Base):
    def test_le_todas_as_paginas_so_com_a_tracks_list(self):
        F.faixas = [faixa(i, f"Nome {i}") for i in range(250)]
        self.assertEqual(len(self.ler()), 250)
        self.assertEqual(set(F.nomes()), {"tracks_list"})
        self.assertEqual({c[0] for c in F.chamadas}, {"initialize", "notifications/initialized", "tools/list", "tools/call"})
        self.assertTrue(all(c[2]["perPage"] == 100 for c in F.chamadas if c[0] == "tools/call"))
        n = len(F.chamadas)
        self.ler()
        self.assertEqual(len(F.chamadas), n, "a lista completa fica guardada por 10 minutos")
        sv._tt["t"] -= sv.TT_CACHE + 1
        self.ler()
        self.assertEqual(len(F.chamadas), 2 * n)

    def test_formatos_de_resposta(self):
        formas = {
            "total": F.forma,
            "sem total, mais": lambda i, t, p, fim: {"items": i, "hasMore": not fim},
            "paginação à parte": lambda i, t, p, fim: {"data": i, "pagination": {"total": t, "page": p, "totalPages": -(-t // 50)}},
            "dentro de data": lambda i, t, p, fim: {"data": {"tracks": i, "totalCount": t}},
            "próxima página": lambda i, t, p, fim: {"results": i, "meta": {"nextPage": None if fim else p + 1}},
            "só a lista": lambda i, t, p, fim: i,
            "total da página": lambda i, t, p, fim: {"tracks": i},
        }
        for nome, forma in formas.items():
            for sse, texto, esquema, primeira in ((False, False, F.esquema, 1), (True, True, {}, 1), (False, True, {}, 0)):
                with self.subTest(nome, sse=sse, primeira=primeira):
                    self.setUp()
                    F.faixas = [faixa(f"id{i}", f"Nome {i}") for i in range(130)]
                    F.forma, F.sse, F.texto, F.esquema, F.maximo, F.primeira = forma, sse, texto, esquema, 50, primeira
                    self.assertEqual(len({f["id"] for f in self.ler()}), 130)

    def test_lista_pela_metade_e_erro(self):
        def caso(nome, **k):
            with self.subTest(nome):
                self.setUp()
                F.faixas = [faixa(i, f"Nome {i}") for i in range(130)]
                F.maximo = 50
                for a, v in k.items():
                    setattr(F, a, v)
                self.erro("traktrain_incomplete")
                self.assertIsNone(sv._tt["v"])
        caso("o total diz mais do que veio", forma=lambda i, t, p, fim: {"tracks": i, "total": t + 1})
        caso("a página é ignorada", forma=lambda i, t, p, fim: {"tracks": [faixa(1, "Nome 1")]})
        caso("o total é só o da página", forma=lambda i, t, p, fim: {"tracks": i, "total": len(i)})
        caso("diz que tem mais, mas vem vazia", forma=lambda i, t, p, fim: {"tracks": i, "hasMore": True})
        caso("vazia sem dizer por quê", faixas=[], forma=lambda i, t, p, fim: {"tracks": i})
        self.assertEqual(F.nomes().count("tracks_list"), 2, "tenta uma segunda vez, do começo, e desiste")

    def test_conta_vazia_de_verdade(self):
        self.assertEqual(self.ler(), [])

    def test_falha_no_meio(self):
        F.faixas = [faixa(i, f"Nome {i}") for i in range(300)]
        F.falha = lambda n, m, a: (500, {"oi": "segredo deles"}) if (a or {}).get("page") == 3 else None
        self.assertNotIn("segredo", self.erro("traktrain_unavailable"))
        F.falha = None
        self.assertEqual(len(self.ler()), 300, "o erro não fica guardado")

    def test_pagina_depois_da_ultima(self):
        for fora in ((400, {"error": "VALIDATION_ERROR"}), {"result": {"isError": True, "content": [{"type": "text", "text": "NOT_FOUND: no page"}]}}):
            self.setUp()
            F.faixas = [faixa(i, f"Nome {i}") for i in range(150)]
            F.falha = lambda n, m, a: fora if (a or {}).get("page", 1) > 2 else None
            self.assertEqual(len(self.ler()), 150)
        F.falha = lambda n, m, a: fora if (a or {}).get("page", 1) > 1 else None
        sv.traktrain_esquecer()
        self.erro("traktrain_unavailable")

    def test_formato_desconhecido(self):
        for d in ({"message": "hello"}, "texto", None, {"tracks": [{"nome": "x"}]}, {"tracks": ["a"]}, {"tracks": [{"id": 1}]}):
            with self.subTest(d):
                self.setUp()
                F.falha = lambda n, m, a: {"result": {"content": [{"type": "text", "text": json.dumps(d)}]}} if a else None
                self.erro("traktrain_format")
        for r in ({"result": None}, {"result": {"tools": []}}):
            F.falha = lambda n, m, a: r if m == "tools/list" else None
            self.erro("traktrain_format")

    def test_erros_do_traktrain(self):
        ferramenta = lambda c: {"result": {"isError": True, "content": [{"type": "text", "text": json.dumps({"error": c})}]}}
        for r, codigo in [((401, {"error": "UNAUTHORIZED"}), "traktrain_key_rejected"),
                          ((403, {"error": "INSUFFICIENT_API_KEY_SCOPE"}), "traktrain_no_read"),
                          ((403, {"errorCode": "PAID_PLAN_REQUIRED"}), "traktrain_plan"),
                          ((403, {}), "traktrain_unavailable"),
                          ((428, {"error": "TERMS_ACCEPTANCE_REQUIRED"}), "traktrain_terms"),
                          ((503, {}), "traktrain_unavailable"),
                          (ferramenta("INSUFFICIENT_API_KEY_SCOPE"), "traktrain_no_read"),
                          ({"error": {"code": -32001, "message": "UNAUTHORIZED: bad key"}}, "traktrain_key_rejected"),
                          ({"error": {"code": -32603, "message": "oops"}}, "traktrain_unavailable")]:
            with self.subTest(r):
                self.setUp()
                F.falha = lambda n, m, a: r if a else None
                self.erro(codigo)

    def test_pausa_pedida_para_de_chamar(self):
        F.faixas = [faixa(1, "Nome")]
        F.falha = lambda n, m, a: (429, {"error": "API_RATE_LIMIT_EXCEEDED"}, {"Retry-After": "90"}) if a else None
        self.assertIn("in 2 minutes", self.erro("traktrain_rate_limited"))
        n, F.falha = len(F.chamadas), None
        self.erro("traktrain_rate_limited")
        self.assertEqual(len(F.chamadas), n, "nenhuma chamada durante a pausa")
        sv._tt["pausa"] = (sv._tt["pausa"][0], time.time() - 1)
        self.assertEqual(len(self.ler()), 1)

    def test_sem_conexao_e_desvio(self):
        antes = sv.TRAKTRAIN
        try:
            sv.TRAKTRAIN = "http://127.0.0.1:9/mcp/v1"
            self.assertEqual(self.erro("traktrain_unavailable"), "No connection to Traktrain.")
        finally:
            sv.TRAKTRAIN = antes
        F.falha = lambda n, m, a: (302, {}, {"Location": antes + "/outro"})
        self.erro("traktrain_unavailable")
        self.assertEqual([c[0] for c in F.chamadas], ["initialize"], "a chave não segue um desvio")

    def test_kits_status_e_apagados(self):
        F.faixas = [faixa(1, "Um"), faixa(2, "Dois", "draft"), faixa(3, "Tres", "private"), faixa(4, "Quatro", "unlisted"),
                    faixa(5, "Kit", drumKit=True), faixa(6, "Outro", type="drum_kit"), faixa(7, "My Drum Kit Vol 2"),
                    faixa(8, "Velho", "deleted"), faixa(9, "Cinco", "scheduled"), faixa(10, "Seis", visibility="private", bpm="140", key="A minor")]
        b = {f["titulo"]: f for f in self.ler()}
        self.assertEqual({t: f["status"] for t, f in b.items()}, {"Um": "publicado", "Dois": "rascunho", "Tres": "privado",
                                                                  "Quatro": "nao_listado", "Cinco": None, "Seis": "privado"})
        self.assertEqual((b["Seis"]["bpm"], b["Um"]["bpm"]), (140, None))

    def test_pede_todos_os_status(self):
        todas = [faixa(i, f"Nome {i}", s) for i, s in enumerate(["published", "draft", "private", "unlisted"] * 40)]
        for esquema, pedidos in [(STATUS, set(STATUS["enum"])), ({"enum": ["all", "published", "draft"]}, {"all"})]:
            self.setUp()
            F.faixas = todas
            F.esquema = {**F.esquema, "status": esquema, "drumKit": {"type": "boolean"}}
            self.assertEqual(len(self.ler()), 160)
            self.assertEqual({c[2]["status"] for c in F.chamadas if c[2]}, pedidos)
            self.assertTrue(all(c[2]["drumKit"] is False for c in F.chamadas if c[2]))
            self.assertIsNone(sv.traktrain_beats(CHAVE)["aviso"])

    def test_avisa_quando_so_ve_publicados(self):
        F.faixas = [faixa(1, "Um")]
        self.assertIn("drafts", sv.traktrain_beats(CHAVE)["aviso"])
        sv.traktrain_esquecer()
        F.faixas = [faixa(1, "Um"), faixa(2, "Dois", "draft")]
        self.assertIsNone(sv.traktrain_beats(CHAVE)["aviso"])

    def test_lista_resumida_sem_status_pede_a_completa(self):
        F.esquema["compact"] = {"type": "boolean", "default": True}
        F.faixas = [faixa(1, "Um", "draft")]
        self.assertEqual(self.ler()[0]["status"], "rascunho")

    def test_duas_leituras_juntas_viram_uma(self):
        F.faixas = [faixa(i, f"Nome {i}") for i in range(30)]
        ts = [threading.Thread(target=self.ler) for _ in range(4)]
        [t.start() for t in ts]
        [t.join() for t in ts]
        self.assertEqual([c[0] for c in F.chamadas].count("initialize"), 1)

    def test_desconectar_no_meio_nao_guarda_a_lista(self):
        F.faixas = [faixa(1, "Um")]
        F.falha = lambda n, m, a: sv.traktrain_esquecer() if a else None
        self.ler()
        self.assertIsNone(sv._tt["v"])


class SoLeitura(unittest.TestCase):
    def test_nenhum_caminho_de_escrita(self):
        src = texto(RAIZ, "studio", "servicos.py")
        tt = src[src.index("# ---------- Traktrain"):src.index("# ---------- 1CE ----------")]
        self.assertEqual(OFICIAL, "https://traktrain.com/mcp/v1")
        self.assertEqual(re.findall(r'self\._pede\("([^"]+)"', tt),
                         ["initialize", "notifications/initialized", "tools/list", "tools/call"])
        self.assertEqual(tt.count('"tools/call"'), 1)
        self.assertIn('"tools/call", {"name": "tracks_list", "arguments": args}', tt)
        self.assertEqual(set(re.findall(r"\btracks_\w+|\b\w+:write\b|\brexport\w*|\bstore_\w+", tt)), {"tracks_list"})
        for outro in os.listdir(os.path.join(RAIZ, "studio")):
            if outro.endswith(".py") and outro != "servicos.py":
                self.assertNotRegex(texto(RAIZ, "studio", outro), r"_TtSessao|tools/call|traktrain\.com/mcp", outro)


class Comparacao(Base):
    """Beats inventados: pastas vazias com um .flp falso, como as do produtor."""

    def setUp(self):
        super().setUp()
        contas.salvar("traktrain", CHAVE, {})
        shutil.rmtree(PASTAS)
        os.makedirs(PASTAS)
        if os.path.exists(bib.MUSICAS):
            os.remove(bib.MUSICAS)
        bib.salvar_config({**bib.config(), "pastas": [PASTAS], "tags": ["@tof"]})
        self.addCleanup(setattr, sv, "samply_catalogo", sv.samply_catalogo)
        self.addCleanup(contas.esquecer, "samply")

    def lista(self, pc=(), tt=(), samply=()):
        for n in pc:
            os.makedirs(os.path.join(PASTAS, n))
            open(os.path.join(PASTAS, n, "p.flp"), "wb").close()
        if samply:
            contas.salvar("samply", "falsa", {})
            sv.samply_catalogo = lambda **_: [{"pid": "p", "fid": f"f{i}", "projeto": "P", "nome": n + ".wav", "titulo": n,
                                               "caminho": "", "criado": 0} for i, n in enumerate(samply)]
        F.faixas = [x if isinstance(x, dict) else faixa(i, x) for i, x in enumerate(tt)]
        sv.traktrain_esquecer()
        bib.beats(force=True)
        r = acervo.lista()
        json.dumps(r)
        self.fontes = r["fontes"]
        self.itens = {i["nome"]: i for i in r["beats"]}
        return {n: (i.get("traktrain") or {}).get("st") for n, i in self.itens.items()}

    def test_nome_igual_com_assinatura_bpm_e_tom(self):
        casos = [("Milk 140 Am @tof", "Milk 140 Am"), ("@tof Milk 140 Am", "MILK 140 AM prod. @tof"),
                 ("Milk 140 Am @tof", "prod. by @tof - Milk 140 Am"),
                 ("Milk 140 Am @tof", faixa(1, "Milk", bpm=140)), ("Milk 140 Am @tof", faixa(1, "Milk", bpm=140, key="A Minor")),
                 ("Milk 140bpm Bbm @tof", faixa(1, "Milk", bpm="140.0", key="A#min")), ("Am 140 Milk", "Milk 140"),
                 ("Café 90 C @tof", faixa(1, "CAFE", bpm=90, key="C Major")), ("Level 99 140 Am", faixa(1, "Level 99", bpm=140)),
                 ("夜 140 Am", faixa(1, "夜", bpm=140))]
        for pc, tt in casos:
            with self.subTest(pc, tt=tt):
                self.setUp()
                self.assertEqual(self.lista([pc], [tt]), {pc: "tem"})
                self.assertEqual([l["tipo"] for l in self.itens[pc]["locais"]], ["pc", "traktrain"])

    def test_parecido_sai_como_possivel(self):
        casos = [("Milk 140 Am @tof", "Milk"), ("Milk 140 Am @tof", faixa(1, "Milk", bpm=150)),
                 ("Milk 140 Am @tof", faixa(1, "Milk", bpm=140, key="C minor")), ("Milk 140 Am @tof", '[FREE] "MILK" Yeat type beat'),
                 ("Milk v2 140 Am", "Milk v3"), ("Milkk 140 Am", "Milk"), ("Night Fall 120 C", "Nightfall"), ("XO 140 Am", "XO Lil Uzi type beat"),
                 ("7 140 Am", '"7" Drake type beat'), ("Milk 140 Am @tof x @nick", "Milk x Nick"), ("untitled 140 Am", faixa(1, "Untitled", bpm=140))]
        for pc, tt in casos:
            with self.subTest(pc, tt=tt):
                self.setUp()
                st = self.lista([pc], [tt])
                titulo = tt if isinstance(tt, str) else tt["title"]
                self.assertEqual(st, {pc: "possivel", titulo: "tem"})
                self.assertEqual(self.itens[pc]["traktrain"]["nomes"], [titulo])
                self.assertEqual([l["tipo"] for l in self.itens[pc]["locais"]], ["pc"])

    def test_falta_so_quando_nada_parece(self):
        pc = ["Milk 140 Am @tof", "The Night 120 C", "beat 12", "Light 90 Dm"]
        self.assertEqual(self.lista(pc, ["Purple 140 Am", "The Day 120 C", "beat 13", "Star 90 Dm"]) | {}, {
            **{n: "falta" for n in pc}, "Purple 140 Am": "tem", "The Day 120 C": "tem", "beat 13": "tem", "Star 90 Dm": "tem"})
        self.assertNotIn("nomes", self.itens[pc[0]]["traktrain"])
        self.assertEqual(self.fontes["traktrain"], {"n": 4, "completo": True, "erro": None, "fora": 0, "status": {"publicado": 4},
                                                    "aviso": "Traktrain did not say if this list includes drafts and private tracks."})

    def test_dois_beats_que_servem_ficam_na_duvida(self):
        self.assertEqual(self.lista(["Milk 140 Am", "Milk 140 Cm"], [faixa(1, "Milk", bpm=140)]),
                         {"Milk 140 Am": "possivel", "Milk 140 Cm": "possivel", "Milk": "tem"})
        self.setUp()
        self.assertEqual(self.lista(["Milk 140 Am", "Milk 140 Cm"], [faixa(1, "Milk", bpm=140, key="Cm")]),
                         {"Milk 140 Am": "possivel", "Milk 140 Cm": "tem"})

    def test_so_no_traktrain_e_repetido(self):
        self.lista([], [faixa(1, "Solo", "draft", bpm=150, key="F minor"), faixa(2, "SOLO", "private"), faixa(3, "")])
        i = self.itens["Solo"]
        self.assertEqual((i["id"], i["bpm"], i["tom"], i["ouvir"], i["audio"], i["data"]), ("t-1", 150, "Fm", None, False, ""))
        self.assertEqual([l["status"] for l in i["locais"]], ["rascunho", "privado"])
        self.assertEqual(len(self.itens), 2)
        self.assertEqual(self.itens["(untitled)"]["traktrain"], {"st": "tem"})

    def test_musica_com_voz_fica_fora(self):
        bib.gravar_json(bib.MUSICAS, {"samply:f0": {"r": "musica"}, "samply:f2": {"r": "mesmo"}})
        st = self.lista(["Square 140 Am", "140 Am @tof"], ["Square ft Nelso", "Outra 90 C"],
                        ["Square ft Nelso", "Blue ft Ana", "Red ft Bia"])
        self.assertEqual(st, {"Square 140 Am": "possivel", "140 Am @tof": None, "Square ft Nelso": None, "Blue ft Ana": None,
                              "Red ft Bia": "falta", "Outra 90 C": "tem"})
        self.assertTrue(self.itens["Square ft Nelso"]["musica"])
        self.assertEqual([l["tipo"] for l in self.itens["Square ft Nelso"]["locais"]], ["samply", "traktrain"])
        self.assertEqual(self.fontes["traktrain"]["fora"], 2)

    def test_erro_nunca_vira_falta(self):
        for falha in (lambda n, m, a: (500, {}), lambda n, m, a: (401, {"error": "UNAUTHORIZED"}) if a else None,
                      lambda n, m, a: (500, {}) if (a or {}).get("page") == 2 else None):
            self.setUp()
            F.falha = falha
            st = self.lista(["Nome 1", "Zebra 90 C"], [faixa(i, f"Nome {i}") for i in range(150)])
            self.assertEqual(st, {"Nome 1": None, "Zebra 90 C": None})
            self.assertEqual([l["tipo"] for i in self.itens.values() for l in i["locais"]], ["pc", "pc"])
            t = self.fontes["traktrain"]
            self.assertEqual((t["n"], t["completo"], bool(t["erro"])), (0, False, True))

    def test_sem_conta_nada_muda(self):
        contas.esquecer("traktrain")
        self.assertEqual(self.lista(["Milk 140 Am"], ["Milk"]), {"Milk 140 Am": None})
        self.assertNotIn("traktrain", self.fontes)
        self.assertEqual(F.chamadas, [])

    def test_rapido_com_listas_grandes(self):
        import random
        r = random.Random(1)
        silabas = "ka lo mi ne ru sa to vi zu pa de gi".split()
        nome = lambda: " ".join("".join(r.choice(silabas) for _ in range(r.randint(1, 3))) for _ in range(r.randint(1, 3)))
        itens = [acervo._novo(f"s-{i}", nome(), "") for i in range(2000)]
        for i in itens:
            i["locais"] = [{"tipo": "samply", "fid": i["id"]}]
        faixas = [{"id": str(i), "titulo": nome(), "status": None, "bpm": None, "tom": None} for i in range(1500)]
        t = time.time()
        acervo._poe_traktrain(faixas, itens, {i["id"]: [i["nome"]] for i in itens}, lambda c: None, lambda *a: None, set(), {})
        self.assertLess(time.time() - t, 15)  # nomes muito parecidos entre si, de propósito; com nomes comuns leva menos de 1 s


class Rotas(Base):
    @classmethod
    def setUpClass(cls):
        cls.srv = ThreadingHTTPServer(("127.0.0.1", PORTA), server.H)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()

    def api(self, path, body=None):
        req = Request(f"http://127.0.0.1:{PORTA}{path}", data=None if body is None else json.dumps(body).encode(),
                      headers={"Content-Type": "application/json", "Origin": f"http://127.0.0.1:{PORTA}"})
        try:
            with urlopen(req) as r:
                return r.status, json.loads(r.read())
        except HTTPError as e:
            return e.code, json.loads(e.read())

    def test_conectar_ler_e_desconectar(self):
        F.faixas = [faixa(1, "Um"), faixa(2, "Dois")]
        http, r = self.api("/api/contas/traktrain", {"chave": f" {CHAVE} "})
        self.assertEqual((http, r["traktrain"]["conectado"], r["traktrain"]["beats"]), (200, True, 2))
        self.assertNotIn(CHAVE, json.dumps(r))
        disco = "".join(texto(DADOS, f) for f in os.listdir(DADOS) if f.startswith("contas"))
        self.assertIn("traktrain", disco)
        self.assertNotIn(CHAVE, disco)
        self.assertEqual(contas.ler("traktrain"), CHAVE)
        n = len(F.chamadas)
        http, r = self.api("/api/acervo")
        self.assertEqual((http, r["fontes"]["traktrain"]["n"], len(F.chamadas)), (200, 2, n), "usa a lista lida ao conectar")
        http, r = self.api("/api/contas/traktrain/sair", {})
        self.assertEqual((http, r["traktrain"]["conectado"]), (200, False))
        self.assertIsNone(contas.ler("traktrain"))
        self.assertIsNone(sv._tt["v"])
        self.assertNotIn("traktrain", self.api("/api/acervo")[1]["fontes"])

    def test_chave_errada_nao_fica_guardada(self):
        http, r = self.api("/api/contas/traktrain", {"chave": "sk_outra_coisa"})
        self.assertEqual((http, F.chamadas), (400, []), "uma chave de outro lugar não sai deste PC")
        self.assertIn("trk_", r["erro"])
        http, r = self.api("/api/contas/traktrain", {"chave": "trk_live_errada"})
        self.assertEqual((http, r["erro"]), (400, "Traktrain rejected this key. Check that you copied it right."))
        F.falha = lambda n, m, a: (403, {"error": "INSUFFICIENT_API_KEY_SCOPE"}) if a else None
        http, r = self.api("/api/contas/traktrain", {"chave": CHAVE})
        self.assertEqual((http, r["codigo"]), (403, "traktrain_no_read"))
        self.assertFalse(self.api("/api/contas")[1]["traktrain"]["conectado"])

    def test_formato_novo_nao_impede_conectar(self):
        F.falha = lambda n, m, a: {"result": {"content": []}} if a else None
        http, r = self.api("/api/contas/traktrain", {"chave": CHAVE})
        self.assertEqual((http, r["traktrain"]["conectado"], r["traktrain"].get("beats")), (200, True, None))
        self.assertEqual(self.api("/api/acervo")[1]["fontes"]["traktrain"]["codigo"], "traktrain_format")


if __name__ == "__main__":
    try:
        unittest.main(verbosity=1)
    finally:
        MCP.shutdown()
        MCP.server_close()
        shutil.rmtree(DADOS, ignore_errors=True)
