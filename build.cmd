@echo off
rem Build a WarStonks test installer (asks to pull first, offers to install). Add --perf to log timings.
cd /d "%~dp0"
node scripts\build-test.mjs %*
pause
