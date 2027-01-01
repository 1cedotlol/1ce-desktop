!macro ONECE_ADD_VERB CLASS VERB TITLE ARGUMENT SELECTION
  WriteRegStr HKCU "Software\Classes\${CLASS}\shell\${VERB}" "" "${TITLE}"
  WriteRegStr HKCU "Software\Classes\${CLASS}\shell\${VERB}" "Icon" "$INSTDIR\onece-desktop.exe"
  WriteRegStr HKCU "Software\Classes\${CLASS}\shell\${VERB}" "MultiSelectModel" "Single"
  WriteRegStr HKCU "Software\Classes\${CLASS}\shell\${VERB}\command" "" '"$INSTDIR\onece-desktop.exe" ${ARGUMENT} "${SELECTION}"'
!macroend

!macro ONECE_REMOVE_VERB CLASS VERB ARGUMENT SELECTION
  ReadRegStr $R0 HKCU "Software\Classes\${CLASS}\shell\${VERB}\command" ""
  StrCmp $R0 '"$INSTDIR\onece-desktop.exe" ${ARGUMENT} "${SELECTION}"' 0 +2
    DeleteRegKey HKCU "Software\Classes\${CLASS}\shell\${VERB}"
!macroend

!macro ONECE_ADD_VERBS
  !insertmacro ONECE_ADD_VERB "SystemFileAssociations\.flp" "OneCeDesktop.Export" "Export 1ce" "--explorer-export" "%1"
  !insertmacro ONECE_ADD_VERB "SystemFileAssociations\.flp" "OneCeDesktop.Upload" "Upload 1ce" "--explorer-upload" "%1"
  !insertmacro ONECE_ADD_VERB "Directory" "OneCeDesktop.Export" "Export 1ce" "--explorer-export" "%1\."
  !insertmacro ONECE_ADD_VERB "Directory" "OneCeDesktop.Upload" "Upload 1ce" "--explorer-upload" "%1\."
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro ONECE_REMOVE_VERBS
  Push $R0
  !insertmacro ONECE_REMOVE_VERB "SystemFileAssociations\.flp" "OneCeDesktop.Export" "--explorer-export" "%1"
  !insertmacro ONECE_REMOVE_VERB "SystemFileAssociations\.flp" "OneCeDesktop.Upload" "--explorer-upload" "%1"
  !insertmacro ONECE_REMOVE_VERB "Directory" "OneCeDesktop.Export" "--explorer-export" "%1\."
  !insertmacro ONECE_REMOVE_VERB "Directory" "OneCeDesktop.Upload" "--explorer-upload" "%1\."
  Pop $R0
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
