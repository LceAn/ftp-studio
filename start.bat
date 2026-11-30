@echo off
setlocal EnableDelayedExpansion
chcp 65001 >nul
title FTP Studio
cd /d "%~dp0"

set "PY="

rem 1) 优先用项目旁的便携环境（如果有）
if exist "%~dp0.venv\Scripts\python.exe" (
    "%~dp0.venv\Scripts\python.exe" -c "import fastapi,uvicorn,pyftpdlib,webview" >nul 2>&1
    if not errorlevel 1 set "PY=%~dp0.venv\Scripts\python.exe"
)

rem 2) 找系统 Python（逐个试，直到找到依赖齐全的）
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
            %%P -c "import fastapi,uvicorn,pyftpdlib,webview" >nul 2>&1
            if not errorlevel 1 set "PY=%%~P"
        )
    )
)

rem 3) 最后试 PATH 里的 python / py
if not defined PY (
    python -c "import fastapi,uvicorn,pyftpdlib,webview" >nul 2>&1
    if not errorlevel 1 set "PY=python"
)
if not defined PY (
    py -3 -c "import fastapi,uvicorn,pyftpdlib,webview" >nul 2>&1
    if not errorlevel 1 set "PY=py -3"
)

if not defined PY (
    echo [INFO] 没找到依赖齐全的 Python，正在安装到系统 Python 3.11...
    set "PY=%LOCALAPPDATA%\Programs\Python\Python311\python.exe"
    if not exist "!PY!" (
        echo [ERROR] 未找到 Python 3.11。请先安装 Python 3.11+ 并勾选 "Add to PATH"。
        pause
        exit /b 1
    )
    "!PY!" -m pip install -r requirements.txt
    if errorlevel 1 (
        echo [ERROR] 依赖安装失败。请手动执行：python -m pip install -r requirements.txt
        pause
        exit /b 1
    )
)

echo.
echo   FTP Studio 正在启动...
echo   稍后会弹出一个名为 "FTP Studio" 的桌面窗口（不是浏览器标签页）。
echo   如果没看到窗口，看一下任务栏；关掉窗口即可退出程序。
echo.
%PY% -m ftp_studio.main
if errorlevel 1 pause
