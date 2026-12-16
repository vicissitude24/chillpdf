; ChillPDF installer hooks. Author: Jorge Maravilla
; The app registers itself as a PDF handler for the current user at first start
; (see src-tauri/src/win.rs). These hooks register it at install time too and
; clean everything up on uninstall.

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "Software\Classes\ChillPDF.Document" "" "PDF Document"
  WriteRegStr HKCU "Software\Classes\ChillPDF.Document\DefaultIcon" "" '"$INSTDIR\chillpdf.exe",0'
  WriteRegStr HKCU "Software\Classes\ChillPDF.Document\shell\open\command" "" '"$INSTDIR\chillpdf.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\.pdf\OpenWithProgids" "ChillPDF.Document" ""
  WriteRegStr HKCU "Software\Classes\Applications\chillpdf.exe" "FriendlyAppName" "ChillPDF"
  WriteRegStr HKCU "Software\Classes\Applications\chillpdf.exe\shell\open\command" "" '"$INSTDIR\chillpdf.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\Applications\chillpdf.exe\SupportedTypes" ".pdf" ""
  WriteRegStr HKCU "Software\Classes\ChillPDF.Drawing" "" "CAD drawing"
  WriteRegStr HKCU "Software\Classes\ChillPDF.Drawing\DefaultIcon" "" '"$INSTDIR\chillpdf.exe",0'
  WriteRegStr HKCU "Software\Classes\ChillPDF.Drawing\shell\open\command" "" '"$INSTDIR\chillpdf.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\.dwg\OpenWithProgids" "ChillPDF.Drawing" ""
  WriteRegStr HKCU "Software\Classes\.dxf\OpenWithProgids" "ChillPDF.Drawing" ""
  WriteRegStr HKCU "Software\Classes\Applications\chillpdf.exe\SupportedTypes" ".dwg" ""
  WriteRegStr HKCU "Software\Classes\Applications\chillpdf.exe\SupportedTypes" ".dxf" ""
  WriteRegStr HKCU "Software\ChillPDF\Capabilities" "ApplicationName" "ChillPDF"
  WriteRegStr HKCU "Software\ChillPDF\Capabilities" "ApplicationDescription" "Fast PDF viewer and editor"
  WriteRegStr HKCU "Software\ChillPDF\Capabilities\FileAssociations" ".pdf" "ChillPDF.Document"
  WriteRegStr HKCU "Software\RegisteredApplications" "ChillPDF" "Software\ChillPDF\Capabilities"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Classes\.pdf\OpenWithProgids" "ChillPDF.Document"
  DeleteRegKey HKCU "Software\Classes\ChillPDF.Document"
  DeleteRegValue HKCU "Software\Classes\.dwg\OpenWithProgids" "ChillPDF.Drawing"
  DeleteRegValue HKCU "Software\Classes\.dxf\OpenWithProgids" "ChillPDF.Drawing"
  DeleteRegKey HKCU "Software\Classes\ChillPDF.Drawing"
  DeleteRegKey HKCU "Software\Classes\Applications\chillpdf.exe"
  DeleteRegKey HKCU "Software\ChillPDF\Capabilities"
  DeleteRegKey /ifempty HKCU "Software\ChillPDF"
  DeleteRegValue HKCU "Software\RegisteredApplications" "ChillPDF"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
