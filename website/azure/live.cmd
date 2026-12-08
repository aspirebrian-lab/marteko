@echo off
rem Puts the site live on Azure. Run it again to put a new version live.
rem It needs the Azure CLI (az) and Node.js (npx):
rem     winget install Microsoft.AzureCLI
rem     winget install OpenJS.NodeJS.LTS
setlocal
set "GROUP=marteko-site"
set "SITE=marteko-site"
cd /d "%~dp0.."

where az >nul 2>&1 || (echo The Azure CLI is missing: winget install Microsoft.AzureCLI& exit /b 1)
where npx >nul 2>&1 || (echo Node.js is missing: winget install OpenJS.NodeJS.LTS& exit /b 1)

call az account show >nul 2>&1 || call az login >nul || exit /b 1
echo This goes live in this subscription:
call az account show --query name -o tsv || exit /b 1
choice /m "Everyone can see the site then. Go on"
if errorlevel 2 exit /b 1

rem Build with the compiler from this checkout so it knows the syntax used by the site.
call cargo run --quiet --release --manifest-path "..\marteko-cli\Cargo.toml" --bin marteko -- build || exit /b 1
call az group create --name %GROUP% --location westeurope -o none || exit /b 1
call az deployment group create --resource-group %GROUP% --name site --template-file azure\main.bicep --parameters name=%SITE% -o none || exit /b 1

rem The key to send files. It only lives in this window, and is never shown.
set "SWA_CLI_DEPLOYMENT_TOKEN="
for /f "delims=" %%t in ('az staticwebapp secrets list --resource-group %GROUP% --name %SITE% --query properties.apiKey -o tsv') do set "SWA_CLI_DEPLOYMENT_TOKEN=%%t"
if not defined SWA_CLI_DEPLOYMENT_TOKEN (echo Azure gave no key to send the files.& exit /b 1)
call npx --yes @azure/static-web-apps-cli@2.1.0 deploy dist --env production || exit /b 1

echo.
echo The site is live:
call az deployment group show --resource-group %GROUP% --name site --query properties.outputs.address.value -o tsv
