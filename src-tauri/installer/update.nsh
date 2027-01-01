; An update that the app started ends with the new version open, or with the old one as it was.
; The copy of the old version stays in the installer's own temporary folder, which goes away with it.

; 1 once the copy is complete
Var OneCeKept
Var OneCeTry

!macro ONECE_KEEP_OLD_VERSION
  ; a file that cannot be written ends the installation, instead of mixing two versions
  AllowSkipFiles off

  ${If} $UpdateMode = 1
  ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    ; the app is closing: its file is free in a moment
    ${ForEach} $OneCeTry 1 40 + 1
      ClearErrors
      FileOpen $0 "$INSTDIR\${MAINBINARYNAME}.exe" a
      ${IfNot} ${Errors}
        FileClose $0
        ${Break}
      ${EndIf}
      Sleep 250
    ${Next}

    InitPluginsDir
    CreateDirectory "$PLUGINSDIR\old"
    ClearErrors
    CopyFiles /SILENT "$INSTDIR\${MAINBINARYNAME}.exe" "$PLUGINSDIR\old"
    ${If} ${FileExists} "$INSTDIR\studio\*.*"
      CopyFiles /SILENT "$INSTDIR\studio" "$PLUGINSDIR\old"
    ${EndIf}
    ${If} ${Errors}
      Abort "There is not enough free space to update."
    ${EndIf}
    StrCpy $OneCeKept 1
  ${EndIf}
!macroend

; NSIS tells `.onInstFailed` about a failure only when someone closes the window. The page knows
; at once, so this is the page of MUI2 (InstallFiles.nsh) with a function at its end.
!macroundef MUI_PAGE_INSTFILES
!macro MUI_PAGE_INSTFILES
  !define MUI_PAGE_CUSTOMFUNCTION_LEAVE OneCeInstallEnded
  !insertmacro MUI_PAGE_INIT
  !insertmacro MUI_PAGEDECLARATION_INSTFILES

  Function OneCeInstallEnded
    ${IfNot} ${Abort}
    ${OrIf} $UpdateMode <> 1
      Return
    ${EndIf}

    ${If} $OneCeKept = 1
      ${Do}
        StrCpy $OneCeTry 0
        ${Do}
          ClearErrors
          CopyFiles /SILENT "$PLUGINSDIR\old\*.*" "$INSTDIR"
          ${IfNot} ${Errors}
            ${ExitDo}
          ${EndIf}
          Sleep 250
          IntOp $OneCeTry $OneCeTry + 1
        ${LoopUntil} $OneCeTry = 4
        ${If} $OneCeTry < 4
          ${ExitDo}
        ${EndIf}
      ${LoopUntil} ${Cmd} `MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "1CE Desktop was not updated, and its files are in use by another program. Close other programs and try again. Your data is safe." IDCANCEL`
    ${EndIf}
    nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
    Quit
  FunctionEnd
!macroend
