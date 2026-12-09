@echo off
rem Installs the Marteko extension into VS Code (copies this folder into
rem %USERPROFILE%\.vscode\extensions). Run it again after changing the extension,
rem then reload VS Code (Ctrl+Shift+P, "Developer: Reload Window").

for /f %%v in ('powershell -NoProfile -Command "(Get-Content -Raw -LiteralPath '%~dp0package.json' | ConvertFrom-Json).version"') do set "VERSION=%%v"
if not defined VERSION exit /b 1
set "TARGET=%USERPROFILE%\.vscode\extensions\marteko.marteko-lang-%VERSION%"
if exist "%TARGET%" rmdir /s /q "%TARGET%"
rem The language had another name before.
set "OLD=%USERPROFILE%\.vscode\extensions\blast.blast-lang-0.1.0"
if exist "%OLD%" rmdir /s /q "%OLD%"
mkdir "%TARGET%"
xcopy /e /i /q /y "%~dp0." "%TARGET%" >nul
del "%TARGET%\install.cmd" >nul 2>&1
echo Marteko extension installed in %TARGET%
echo Reload VS Code to use it.
