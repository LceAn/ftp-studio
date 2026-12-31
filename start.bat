@echo off
setlocal EnableDelayedExpansion
title FTP Studio
cd /d "%~dp0"

set "PY="

rem Prefer project-local venv
if exist "%~dp0.venv\Scripts\python.exe" (
    "%~dp0.venv\Scripts\python.exe" -c "import fastapi,uvicorn,pyftpdlib,webview,OpenSSL" >nul 2>&1
    if not errorlevel 1 set "PY=%~dp0.venv\Scripts\python.exe"
)

rem Find a system Python that has all dependencies
if not defined PY (
    for %%P in (
        "%LOCALAPPDATA%\Programs\Python\Python311\python.exe"
        "%LOCALAPPDATA%\Programs\Python\Python312\python.exe"
        "%LOCALAPPDATA%\Programs\Python\Python313\python.exe"
        "C:\Python311\python.exe"
        "C:\Python312\python.exe"
        "C:\Python313\python.exe"
    ) do (
        if exist %%P (
            %%P -c "import fastapi,uvicorn,pyftpdlib,webview,OpenSSL" >nul 2>&1
            if not errorlevel 1 set "PY=%%~P"
        )
    )
)

rem Fall back to PATH
if not defined PY (
    python -c "import fastapi,uvicorn,pyftpdlib,webview,OpenSSL" >nul 2>&1
    if not errorlevel 1 set "PY=python"
)
if not defined PY (
    py -3 -c "import fastapi,uvicorn,pyftpdlib,webview,OpenSSL" >nul 2>&1
    if not errorlevel 1 set "PY=py -3"
)

if not defined PY (
    echo [INFO] No Python with dependencies found. Installing into Python 3.11...
    set "PY=%LOCALAPPDATA%\Programs\Python\Python311\python.exe"
    if not exist "!PY!" (
        echo [ERROR] Python 3.11 not found. Install Python 3.11+ with "Add to PATH" checked.
        pause
        exit /b 1
    )
    "!PY!" -m pip install -r requirements.txt
    if errorlevel 1 (
        echo [ERROR] Dependency install failed. Run manually: python -m pip install -r requirements.txt
        pause
        exit /b 1
    )
)

echo.
echo   Starting FTP Studio...
echo   A desktop window named "FTP Studio" will appear (not a browser tab).
echo   Close that window to quit.
echo.
%PY% -m ftp_studio.main
if errorlevel 1 pause
