@echo off
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0cs-build.ps1" %*
