@echo off
setlocal
chcp 65001 >nul
cd /d "%~dp0"
call Python312.cmd
if errorlevel 1 goto done
%PY312% update.py --restore
:done
pause
