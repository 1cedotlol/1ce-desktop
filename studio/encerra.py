# Quando o 1CE Desktop pode fechar o Studio para atualizar. O app pergunta em /api/app/trabalho e pede para fechar em
# /api/app/encerrar (server.py). Nada é interrompido: com trabalho em andamento, a resposta é o motivo.
import re, threading
from contextlib import contextmanager

import migracao, sessao, stems

ESPERA = 3    # s que um pedido curto da janela tem para acabar
VALE = 20     # s que o Studio fica sem aceitar pedidos, à espera de o app encerrar este processo
_ENVIO = re.compile(r"^/api/pitch/email/(enviar|repetir)$")
_muda = threading.Condition()
_pedidos = []
_fechando = False


def _motivo(path):
    """`busy` é tudo o que acaba logo e não precisa de nome."""
    return "pitch" if _ENVIO.match(path) else "files" if path == "/api/nomes/aplicar" else "busy"


@contextmanager
def pedido(path):
    """Um pedido que pode gravar algo. Dá False quando o app já vai fechar: o pedido não começa."""
    motivo = _motivo(path)
    with _muda:
        aceito = not _fechando
        if aceito:
            _pedidos.append(motivo)
    try:
        yield aceito
    finally:
        if aceito:
            with _muda:
                _pedidos.remove(motivo)
                _muda.notify_all()


def _motivos():
    envio = migracao.JOB["ativo"] or any(j.get("ativo") for j in list(stems.JOBS.values()))
    return sorted({*_pedidos, *(["upload"] if envio else [])})


def trabalho():
    """O que impede a atualização agora, sem contar o que acaba logo."""
    with _muda:
        return [m for m in _motivos() if m != "busy"]


def encerrar():
    """Espera os pedidos curtos e deixa o Studio pronto para ser fechado. Devolve o motivo quando não pode."""
    global _fechando
    with _muda:
        if _fechando:
            return ["busy"]
        _muda.wait_for(lambda: not _pedidos, ESPERA)
        motivos = _motivos()
        if _fechando or motivos:
            return motivos or ["busy"]
        _fechando = True
    # fechar no meio de uma renovação perderia o login: o token de renovação só vale uma vez
    if not sessao._lock.acquire(timeout=ESPERA):
        _abre()
        return ["busy"]
    volta = threading.Timer(VALE, _volta)
    volta.daemon = True
    volta.start()
    return []


def _abre():
    global _fechando
    with _muda:
        _fechando = False


def _volta():
    """O app não fechou o Studio: tudo volta a funcionar."""
    sessao._lock.release()
    _abre()
