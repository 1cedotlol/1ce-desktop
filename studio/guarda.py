# Guarda dos dados do usuário (T237): login, pastas, votos, Pitch. Regras:
#   - gravar é tudo ou nada: queda de luz ou app fechado no meio deixa o arquivo antigo ou o novo, inteiro;
#   - cada arquivo tem uma cópia igual ao lado (.bak); se ele não abre, volta da cópia e fica um aviso;
#   - arquivo danificado não é apagado: vai para o lado com .damaged-<data> no nome (ficam os 3 últimos de cada);
#   - no login, cada gravação tem um número e vale a maior: um token antigo nunca volta (ver ler_numerado);
#   - arquivo ocupado (antivírus, backup) não é arquivo vazio: espera, usa a cópia ou dá erro, e nada é trocado.
# As mesmas regras valem para os arquivos do app nativo (src-tauri/src/safe_file.rs).
import copy, glob, json, os, sys, threading, time, uuid

ESPERA = 2.0  # segundos tentando de novo quando outro programa está com o arquivo aberto
MAX_DANIFICADOS = 3  # quantos arquivos danificados ficam guardados de cada um
# Uma leitura ou gravação por vez: no Windows, trocar um arquivo que outra thread está lendo dá "acesso negado".
_io = threading.RLock()
_conferidos = set()  # arquivos cuja cópia já está igual nesta execução
_memoria = {}  # a última gravação de cada arquivo com número: path -> (número, bytes)

# o que cada arquivo guarda, para a frase do aviso (src-tauri/src/notices.rs)
ASSUNTO = {"contas.json": "signin", "config.json": "folders", "pitch.json": "pitch", "nomes.json": "names",
           "musicas.json": "songs", "stems-votos.json": "stems", "stems-envios.json": "stems",
           "migracao.json": "moves", "tela.json": "screen"}


def _insistir(fn, espera=None):
    """Repete enquanto outro programa segura o arquivo. Um arquivo que não existe não é repetido."""
    fim = time.monotonic() + (ESPERA if espera is None else espera)
    while True:
        try:
            return fn()
        except FileNotFoundError:
            raise
        except OSError:
            if time.monotonic() > fim:
                raise
            time.sleep(0.02)


def ler_bytes(path):
    """O conteúdo do arquivo, ou None se ele não existe. Ocupado além da espera: OSError."""
    def abrir():
        with open(path, "rb") as f:
            return f.read()
    with _io:
        try:
            return _insistir(abrir)
        except FileNotFoundError:
            return None


def escrever(path, dados, espera=None):
    """Troca o arquivo de uma vez, com os dados já no disco antes da troca."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = f"{path}.{threading.get_ident()}.tmp"
    with _io:
        try:
            with open(tmp, "wb") as f:
                f.write(dados)
                f.flush()
                os.fsync(f.fileno())
            _insistir(lambda: os.replace(tmp, path), espera)
        except OSError:
            try:
                os.remove(tmp)
            except OSError:
                pass
            raise


def em_json(obj):
    return json.dumps(obj, ensure_ascii=False, indent=1).encode("utf-8")


def _abre(dados, valido):
    """(True, objeto) se os bytes são um JSON inteiro do formato esperado."""
    try:
        obj = json.loads(dados.decode("utf-8-sig"))
    except (ValueError, RecursionError):
        return False, None
    return (True, obj) if isinstance(obj, dict) and (valido is None or valido(obj)) else (False, None)


def _apagar(paths):
    for p in paths:
        try:
            os.remove(p)
        except OSError:
            pass


def _repor(path, dados):
    """Iguala um arquivo ao que vale, sem esperar. Se não der agora, a próxima leitura tenta de novo."""
    try:
        escrever(path, dados, espera=0)
        return True
    except OSError:
        return False


def _sobras(path):
    """Arquivos .tmp de uma gravação interrompida (app fechado ou queda de luz no meio)."""
    return glob.glob(glob.escape(path) + ".*.tmp")


def _copiar(path, dados):
    """Deixa a cópia igual ao arquivo. Se não der agora, a próxima leitura ou gravação tenta de novo."""
    if path not in _conferidos:
        _apagar(_sobras(path))
    try:
        if ler_bytes(path + ".bak") != dados:
            escrever(path + ".bak", dados)
        _conferidos.add(path)
    except OSError:
        _conferidos.discard(path)


def _encostar(path):
    """Tira do caminho um arquivo danificado, sem apagar. Só o nome muda: conteúdo cifrado e permissões ficam iguais."""
    base = destino = f"{path}.damaged-{time.strftime('%Y%m%d-%H%M%S')}"
    n = 1
    while os.path.exists(destino):
        n += 1
        destino = f"{base}-{n}"
    outros = danificados(path.removesuffix(".bak"))
    # a ordem é a de quando foi encostado, não a da última gravação, e vale também no mesmo instante ou com o relógio atrasado
    hora = max([time.time_ns()] + [os.stat(p).st_mtime_ns + 1000 for p in outros])
    _insistir(lambda: os.replace(path, destino))
    try:
        os.utime(destino, ns=(hora, hora))
    except OSError:
        pass
    _apagar(outros[:max(0, len(outros) + 1 - MAX_DANIFICADOS)])  # o de agora sempre fica


def danificados(path):
    """Os arquivos danificados guardados deste (e da cópia dele), do mais antigo para o mais novo."""
    return sorted(glob.glob(glob.escape(path) + ".damaged-*") + glob.glob(glob.escape(path) + ".bak.damaged-*"),
                  key=lambda p: (os.stat(p).st_mtime_ns, p))


def esquecer_danificados(path):
    """O usuário saiu da conta: nem nos arquivos danificados fica login neste PC."""
    with _io:
        _apagar(danificados(path))


def _avisado(assunto, estado, pasta):
    """Se o mesmo aviso ainda está lá, sem o "Got it" do usuário."""
    for p in glob.glob(os.path.join(glob.escape(pasta), "*.json")):
        try:
            ok, a = _abre(ler_bytes(p) or b"", None)
        except OSError:
            continue
        if ok and a.get("what") == assunto and a.get("state") == estado:
            return True
    return False


def avisar(assunto, estado, pasta):
    """Deixa um aviso para a tela: um arquivo por aviso, que só sai quando o usuário clica em "Got it"."""
    pasta = os.environ.get("STUDIO_AVISOS") or pasta
    if _avisado(assunto, estado, pasta):
        return
    agora = time.time()
    try:
        escrever(os.path.join(pasta, f"{int(agora * 1000)}-{uuid.uuid4().hex[:8]}.json"),
                 em_json({"what": assunto, "state": estado, "at": int(agora)}))
    except OSError as e:
        print(f"aviso de dados não gravado ({assunto}, {estado}): {e}", file=sys.stderr, flush=True)


def _aviso_de(path, estado):
    avisar(ASSUNTO.get(os.path.basename(path), "app"), estado, os.path.join(os.path.dirname(path), "avisos"))


def ler(path, padrao, valido=None):
    """O objeto guardado. Sem arquivo e sem cópia (primeira vez): `padrao`.
    Danificado ou sumido: volta da cópia, com aviso. Sem cópia boa: `padrao`, com aviso.
    Ocupado: a cópia, sem mexer em nada; sem cópia, OSError (nunca `padrao`)."""
    with _io:
        try:
            dados = ler_bytes(path)
        except OSError:
            ok, obj = _abre(ler_bytes(path + ".bak") or b"", valido)
            if ok:
                return obj
            raise
        if dados is not None:
            ok, obj = _abre(dados, valido)
            if ok:
                if path not in _conferidos:
                    _copiar(path, dados)
                return obj
        reserva = ler_bytes(path + ".bak")
        if dados is None and reserva is None:
            return copy.deepcopy(padrao)
        boa, obj = _abre(reserva or b"", valido)
        if dados is not None:
            try:
                _encostar(path)
            except OSError:
                if not boa:
                    raise
                return obj  # preso por outro programa: fica para a próxima leitura
        if boa:
            if _repor(path, reserva):
                _conferidos.add(path)
                _aviso_de(path, "restored")
            return obj
        if reserva is not None:
            _encostar(path + ".bak")
        _aviso_de(path, "lost")
        return copy.deepcopy(padrao)


def gravar(path, obj):
    """Grava o arquivo e a cópia. Se o arquivo não pôde ser gravado, OSError: quem chamou sabe que não ficou guardado."""
    dados = em_json(obj)
    with _io:
        escrever(path, dados)
        _copiar(path, dados)


# ---------- o login ----------
# O token de renovação da 1CE só vale uma vez: voltar a um token antigo encerra a sessão. Por isso o arquivo do login
# tem um número que sobe a cada gravação ("n"), e a leitura olha os dois arquivos e a memória: vale o maior.
def _numero(obj):
    n = obj.get("n")
    return n if isinstance(n, int) else 0


def ler_numerado(path):
    """O login guardado, sempre o último gravado. O que estiver atrasado, sumido ou danificado é igualado a ele."""
    with _io:
        lugares, bons, ocupado = {}, [], None
        for p in (path, path + ".bak"):
            try:
                dados = ler_bytes(p)
            except OSError as e:
                ocupado = e
                continue
            lugares[p] = dados
            ok, obj = _abre(dados or b"", None)
            if ok:
                bons.append((_numero(obj), dados, obj))
            elif dados is not None:
                lugares[p] = False  # danificado
        sobras = [] if path in _conferidos else _sobras(path)
        for p in sobras:  # a queda pode ter sido logo antes da troca: o token novo está só aqui
            try:
                dados = ler_bytes(p) or b""
            except OSError:
                continue
            ok, obj = _abre(dados, None)
            if ok:
                bons.append((_numero(obj), dados, obj))
        if path in _memoria:
            n, dados = _memoria[path]
            bons.append((n, dados, json.loads(dados)))
        if not bons and ocupado:
            raise ocupado
        danificado = lugares.get(path) is False
        sumido = bool(bons) and path in lugares and lugares[path] is None
        for p, dados in lugares.items():
            if dados is False:
                try:
                    _encostar(p)
                except OSError:
                    if not bons:
                        raise
        if not bons:
            if False in lugares.values():
                _aviso_de(path, "lost")
            return {}
        n, dados, obj = max(bons, key=lambda b: b[0])  # no empate, o arquivo principal
        iguais = [lugares.get(p) == dados or p in lugares and _repor(p, dados) for p in (path + ".bak", path)]
        if iguais[1] and (danificado or sumido):
            _aviso_de(path, "restored")
        if all(iguais):
            _apagar(sobras)
            _conferidos.add(path)
        _memoria[path] = (n, dados)
        return obj


def gravar_numerado(path, obj):
    """Grava o login: primeiro na cópia, depois no arquivo. Em qualquer ponto que o app pare, um dos dois tem o último
    token. OSError só se nenhum aceitou; nesse caso ele vale na memória e a próxima leitura tenta gravar de novo."""
    with _io:
        obj["n"] = max(_numero(obj), _memoria.get(path, (0,))[0]) + 1
        dados = em_json(obj)
        _memoria[path] = (obj["n"], dados)
        falhas = []
        for p in (path + ".bak", path):
            try:
                escrever(p, dados)
            except OSError as e:
                falhas.append(e)
        if len(falhas) == 2:
            raise falhas[1]
