# Google Drive no Studio, pelo app oficial "Google Drive para computador": o Drive aparece como um disco
# (G:) ou como a pasta "My Drive" no perfil (modo espelho). O usuário escolhe as pastas de beats de lá e o
# Studio as lê como lê as pastas do PC. Não usa chave nem conta; tirar o Drive do app não apaga nada.
import ctypes, os, string, time

import biblioteca as bib

BAIXAR = "https://www.google.com/drive/download/"
ESPELHO = ("My Drive", "Meu Drive", "Google Drive")  # nomes da pasta no modo espelho
_k = ctypes.WinDLL("kernel32", use_last_error=True) if os.name == "nt" else None
if _k:
    _k.GetVolumeInformationW.argtypes = [ctypes.c_wchar_p, ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_void_p,
                                         ctypes.c_void_p, ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_uint32]
    _k.GetDriveTypeW.argtypes = [ctypes.c_wchar_p]
    _k.SetThreadErrorMode.argtypes = [ctypes.c_uint32, ctypes.c_void_p]


def _rotulo(raiz):
    nome, sist = ctypes.create_unicode_buffer(261), ctypes.create_unicode_buffer(261)
    return nome.value if _k.GetVolumeInformationW(raiz, nome, 261, None, None, None, sist, 261) else ""


def _subpastas(p, limite=40):
    try:
        with os.scandir(p) as it:
            nomes = [e.name for e in it if e.is_dir() and not e.name.startswith((".", "$"))
                     and e.name != "System Volume Information"]
    except OSError:
        return []
    return [{"nome": n, "caminho": os.path.join(p, n)} for n in sorted(nomes, key=str.lower)[:limite]]


def _discos():
    """Discos montados pelo Google Drive para computador (rótulo "Google Drive")."""
    if not _k:
        return []
    velho = ctypes.c_uint32(0)
    _k.SetThreadErrorMode(0x0001, ctypes.byref(velho))  # sem a janela "insira um disco"
    try:
        mask, out = _k.GetLogicalDrives(), []
        for i, letra in enumerate(string.ascii_uppercase):
            raiz = letra + ":\\"
            if not mask >> i & 1 or _k.GetDriveTypeW(raiz) in (0, 1, 5):
                continue
            if "google drive" in _rotulo(raiz).lower() or os.path.isdir(os.path.join(raiz, ".shortcut-targets-by-id")):
                out.append(raiz)
        return out
    finally:
        _k.SetThreadErrorMode(velho.value, None)


def achar():
    """Onde o Google Drive está neste PC: [{caminho, nome, sub: [{nome, caminho}]}]."""
    locais = []
    for raiz in _discos():
        for x in _subpastas(raiz, 10):
            locais.append({**x, "sub": _subpastas(x["caminho"])})
    for nome in ESPELHO:
        p = os.path.join(bib.HOME, nome)
        if os.path.isdir(p) and not any(os.path.normcase(l["caminho"]) == os.path.normcase(p) for l in locais):
            locais.append({"nome": nome, "caminho": p, "sub": _subpastas(p)})
    return locais


def pastas():
    return list(bib.config().get("drive") or [])


def publico():
    return [{"caminho": p, "existe": os.path.isdir(p)} for p in pastas()]


def resumo():
    c = bib.config()
    ps = c.get("drive") or []
    return {"conectado": bool(ps), "nome": "Google Drive", "pastas": len(ps), "desde": c.get("drive_desde") if ps else None}


def salvar(lista):
    """Troca a lista de pastas do Drive. Só confere as novas: uma já salva pode estar fora do ar com o Drive fechado."""
    c = bib.config()
    antes = {os.path.normcase(p) for p in c.get("drive") or []}
    novas, vistos = [], set()
    for p in lista or []:
        p = os.path.normpath(str(p).strip().strip('"'))
        if os.path.normcase(p) in vistos:
            continue
        if os.path.normcase(p) not in antes:
            if not os.path.isabs(p):
                raise ValueError(f"Use the full folder path (e.g. G:\\My Drive\\beats): {p}")
            if not os.path.isdir(p):
                raise ValueError(f"Folder not found: {p}. Is Google Drive for desktop running and signed in?")
        vistos.add(os.path.normcase(p))
        novas.append(p)
    c["drive"] = novas
    if novas:
        c.setdefault("drive_desde", int(time.time()))
    else:
        c.pop("drive_desde", None)
    bib.salvar_config(c)
    bib.beats(force=True)


def abrir_download():
    os.startfile(BAIXAR)
