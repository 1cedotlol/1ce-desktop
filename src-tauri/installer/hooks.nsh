; What the installer does besides what Tauri gives it.
!include "${__FILEDIR__}\explorer.nsh"
!include "${__FILEDIR__}\update.nsh"

!macro NSIS_HOOK_PREINSTALL
  !insertmacro ONECE_KEEP_OLD_VERSION
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro ONECE_ADD_VERBS
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro ONECE_REMOVE_VERBS
!macroend
