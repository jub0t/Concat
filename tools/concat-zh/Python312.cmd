@echo off
set "PY312="
py -3.12 -c "import tkinter,venv,struct; assert struct.calcsize('P')==8" >nul 2>&1
if not errorlevel 1 (
  set "PY312=py -3.12"
  exit /b 0
)
if exist "%LocalAppData%\Programs\Python\Python312\python.exe" (
  set "PATH=%LocalAppData%\Programs\Python\Python312;%PATH%"
)
python -c "import sys,tkinter,venv,struct; assert sys.version_info[:2]==(3,12) and struct.calcsize('P')==8" >nul 2>&1
if not errorlevel 1 (
  set "PY312=python"
  exit /b 0
)
echo 需要 64 位 Python 3.12，安装时请保留 Tcl/Tk 和启动器。
echo 若只想试听和对比，请直接打开 Test.html。
choice /c YN /m "是否使用 Windows 软件包管理器安装 Python 3.12"
if errorlevel 2 exit /b 1
winget install -e --id Python.Python.3.12 --source winget --scope user
if errorlevel 1 (
  echo 自动安装未完成，请使用 Python 官方安装程序。
  start "" "https://www.python.org/downloads/release/python-31210/"
)
echo 安装完成后请重新双击刚才的启动文件。
exit /b 1
