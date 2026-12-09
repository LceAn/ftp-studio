@echo off
chcp 65001 >nul
cd /d "%~dp0"
echo 正在以管理员身份启动 FTP Studio...
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath '%~dp0ftp-studio.exe' -WorkingDirectory '%~dp0' -Verb RunAs"
