@echo off
rem Pull and build WarStonks for testing. Add --perf to log timings.
cd /d "%~dp0"
node scripts\build-test.mjs %*
pause
