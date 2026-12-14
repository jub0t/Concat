@echo off
setlocal
chcp 65001 >nul
cd /d "%~dp0"
call Python312.cmd
if errorlevel 1 goto done
if not "%~1"=="" goto custom
echo Concat 中文语音组件  /  初次安装
echo 1  字幕和配音（NVIDIA，建议预留 35 GB）
echo 2  只安装字幕识别（NVIDIA）
echo 3  只安装中文配音（NVIDIA）
echo 4  字幕和配音（CPU）
echo 5  退出
choice /c 12345 /n /m "请选择 1-5 "
if errorlevel 5 exit /b
if errorlevel 4 (set "ARGS=--cpu") else if errorlevel 3 (set "ARGS=--only tts") else if errorlevel 2 (set "ARGS=--only asr") else (set "ARGS=")
%PY312% install.py %ARGS%
goto result
:custom
%PY312% install.py %*
:result
if errorlevel 1 echo 安装未完成。请查看上方错误信息，修复后可在同一目录重试。
:done
pause
