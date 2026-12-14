@echo off
setlocal
chcp 65001 >nul
cd /d "%~dp0"
set "CONCAT_ZH_HOME=%CD%"
if exist "%~dp0concat.exe" (
    start "" "%~dp0concat.exe"
    exit /b
)
if exist "..\..\src\target\app\concat.exe" (
    start "" "..\..\src\target\app\concat.exe"
    exit /b
)
call Python312.cmd
if errorlevel 1 (
    pause
    exit /b 1
)
%PY312% desktop.py
if errorlevel 1 pause
