# Chaves de API do usuário (Samply e 1CE) e a sessão do "Entrar com 1CE" (par de tokens do Desktop).
# Ficam cifradas com a conta do Windows (DPAPI): o arquivo só abre neste PC, com este usuário.
# O navegador nunca recebe chave nem token de volta.
import base64, ctypes, os, threading, time
from ctypes import wintypes

from biblioteca import DADOS, ler_json, gravar_json

ARQ = os.path.join(DADOS, "contas.json")
SERVICOS = {"samply": "Samply", "onece": "1CE"}
_ENTROPIA = b"1ce-studio/contas/v1"
_lock = threading.Lock()


class _Blob(ctypes.Structure):
    _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]


_c = ctypes.windll.crypt32
_k = ctypes.windll.kernel32
_c.CryptProtectData.argtypes = [ctypes.POINTER(_Blob), wintypes.LPCWSTR, ctypes.POINTER(_Blob),
                                ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(_Blob)]
_c.CryptProtectData.restype = wintypes.BOOL
_c.CryptUnprotectData.argtypes = [ctypes.POINTER(_Blob), ctypes.c_void_p, ctypes.POINTER(_Blob),
                                  ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(_Blob)]
_c.CryptUnprotectData.restype = wintypes.BOOL
_k.LocalFree.argtypes = [ctypes.c_void_p]
_k.LocalFree.restype = ctypes.c_void_p


def _blob(data):
    buf = ctypes.create_string_buffer(data, len(data))
    return _Blob(len(data), ctypes.cast(buf, ctypes.POINTER(ctypes.c_char))), buf


def _dpapi(cifrar, data):
    entrada, b1 = _blob(data)
    entropia, b2 = _blob(_ENTROPIA)
    saida = _Blob()
    if cifrar:
        ok = _c.CryptProtectData(ctypes.byref(entrada), "1CE Studio", ctypes.byref(entropia), None, None, 1, ctypes.byref(saida))
    else:
        ok = _c.CryptUnprotectData(ctypes.byref(entrada), None, ctypes.byref(entropia), None, None, 1, ctypes.byref(saida))
    if not ok:
        raise OSError("Windows could not open the saved key.")
    try:
        return ctypes.string_at(saida.pbData, saida.cbData)
    finally:
        _k.LocalFree(ctypes.cast(saida.pbData, ctypes.c_void_p))


def ler(servico):
    reg = ler_json(ARQ, {}).get(servico)
    if not reg:
        return None
    try:
        return _dpapi(False, base64.b64decode(reg["blob"])).decode("utf-8")
    except (OSError, ValueError, KeyError):
        return None


def salvar(servico, chave, info):
    blob = base64.b64encode(_dpapi(True, chave.encode("utf-8"))).decode()
    with _lock:
        d = ler_json(ARQ, {})
        d[servico] = {"blob": blob, "info": info, "quando": int(time.time())}
        gravar_json(ARQ, d)


def info(servico):
    reg = ler_json(ARQ, {}).get(servico) or {}
    return reg.get("info") or {}


def trocar(servico, chave):
    """Troca só o segredo guardado (o par novo de tokens da sessão 1CE), mantendo info e data."""
    blob = base64.b64encode(_dpapi(True, chave.encode("utf-8"))).decode()
    with _lock:
        d = ler_json(ARQ, {})
        if servico not in d:
            return False
        d[servico]["blob"] = blob
        gravar_json(ARQ, d)
        return True


def atualizar_info(servico, info):
    with _lock:
        d = ler_json(ARQ, {})
        if servico in d:
            d[servico]["info"] = {**d[servico].get("info", {}), **info}
            gravar_json(ARQ, d)


def remover(servico):
    with _lock:
        d = ler_json(ARQ, {})
        if d.pop(servico, None) is not None:
            gravar_json(ARQ, d)


def resumo():
    d = ler_json(ARQ, {})
    return {s: {"conectado": s in d, "nome": n, **(d[s].get("info", {}) if s in d else {}),
                "desde": d[s].get("quando") if s in d else None} for s, n in SERVICOS.items()}
