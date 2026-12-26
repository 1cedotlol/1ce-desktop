# Testes dos fins da janela do Google Drive (studio/gdrive_conta.py). A 1CE é trocada por uma função:
# nada vai para a rede, nenhuma janela abre e o login guardado neste PC não é lido.
# Rodar: python -I tests/studio_gdrive_conta_test.py
import os, shutil, sys, tempfile, time, unittest

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DADOS = tempfile.mkdtemp(prefix="gdrive-conta-test-")
os.environ.update(STUDIO_DADOS=DADOS, STUDIO_MIDIA=os.path.join(DADOS, "midia"))
sys.path.insert(0, os.path.join(RAIZ, "studio"))
import gdrive_conta  # noqa: E402

FLUXO = "f" * 43


class Fins(unittest.TestCase):
    def fim(self, codigo):
        pedidos = []
        gdrive_conta._api = lambda path, *a, **k: pedidos.append(path) or {"flowId": FLUXO, "status": "error", "error": codigo, "files": []}
        gdrive_conta.FLUXO.update(id=FLUXO, url="https://api.invalid/auth/google-drive/start", ate=time.time() + 600)
        r = gdrive_conta.fluxo()
        self.assertEqual(pedidos, ["/flows/" + FLUXO])
        self.assertEqual(gdrive_conta.fluxo(), {"st": None}, "o resultado sai uma vez só")
        return r

    def test_cada_erro_tem_o_seu_texto(self):
        for codigo, trecho in [("google_drive_session_missing", "not signed in to 1CE"),
                               ("google_drive_other_account", "another 1CE account"),
                               ("google_drive_scope_missing", "did not give access"),
                               ("google_drive_unavailable", "not answering"),
                               ("<script>", "could not add the files"), (None, "could not add the files")]:
            r = self.fim(codigo)
            self.assertEqual(r["st"], "error")
            self.assertIn(trecho, r["msg"])
            self.assertNotIn("<", r["msg"])


if __name__ == "__main__":
    try:
        unittest.main(verbosity=1)
    finally:
        shutil.rmtree(DADOS, ignore_errors=True)
