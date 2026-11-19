COMMENT : WAIT FOR PROCESS process-name matching + shared timeout tail (22-wait-window-process)
WAIT FOR PROCESS : notepad.exe : appear : 5000 : 0
WAIT FOR PROCESS : chrome.exe : disappear : 10000 : 1
WAIT FOR PROCESS : *code* : appear : 0 : 1
WAIT FOR PROCESS : firefox$ : appear : 3000 : 1
WAIT FOR PROCESS : ^winword : appear : 0 : 1
WAIT FOR PROCESS : My :: Proc : appear : 0 : 0
WAIT FOR PROCESS : proc : appear
WAIT FOR PROCESS : proc : appear : -250 : 0
WAIT FOR PROCESS : proc : disappear : 999999999 : 1
WAIT FOR PROCESS : proc : appear : 0 : 0 : extra : tail
WAIT FOR PROCESS : proc : Gone : 0 : 0
WAIT FOR PROCESS : proc : appear : 0 : 1 :
100 : WAIT FOR PROCESS : delayedproc.exe : disappear : 4000 : 0
