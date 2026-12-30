Set WshShell = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
scriptDir = fso.GetParentFolderName(WScript.ScriptFullName)
repoDir = fso.GetParentFolderName(scriptDir)

exeDist = repoDir & "\dist-app\skills-hub.exe"

If Not fso.FileExists(exeDist) Then WScript.Quit 1
WshShell.Run """" & exeDist & """ --minimized", 0, False
