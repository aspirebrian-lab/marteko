@echo off
rem Installs the BLAST extension into VS Code (copies this folder into
rem %USERPROFILE%\.vscode\extensions). Run it again after changing the extension,
rem then reload VS Code (Ctrl+Shift+P, "Developer: Reload Window").

set "TARGET=%USERPROFILE%\.vscode\extensions\blast.blast-lang-0.1.0"
if exist "%TARGET%" rmdir /s /q "%TARGET%"
mkdir "%TARGET%"
xcopy /e /i /q /y "%~dp0." "%TARGET%" >nul
del "%TARGET%\install.cmd" >nul 2>&1
echo BLAST extension installed in %TARGET%
echo Reload VS Code to use it.
