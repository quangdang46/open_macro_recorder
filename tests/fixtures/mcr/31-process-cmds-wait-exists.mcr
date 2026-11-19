WAIT FOR PROCESS : notepad.exe : appear : 5000 : 0
WAIT FOR PROCESS : explorer.exe : disappear : 10000 : 1
WAIT FOR PROCESS : dotnet : appear : 0 : 0
WAIT FOR PROCESS : p : appear
WAIT FOR PROCESS : p : appear : -3000 : 1
WAIT FOR PROCESS : my app : disappear : 1500 : 0
WAIT FOR PROCESS : a :: b : appear : 0 : 0
WAIT FOR PROCESS : ^chrome.* : appear : 250 : 1
WAIT FOR PROCESS : foo.exe.exe : appear : 0 : 0
IF PROCESS EXISTS : chrome.exe
IF PROCESS EXISTS : firefox : 1
IF PROCESS EXISTS : dotnet :: host : 0
IF PROCESS EXISTS : spotify
