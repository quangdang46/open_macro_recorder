WAIT FOR : Notepad : appear : 5000 : 0
WAIT FOR : Notepad : disappear : 3000 : 1
WAIT FOR : My Doc :: Title : appear : 10000 : 0
WAIT FOR : *error* : appear : 0 : 1
CLOSE WINDOW : Calculator : 0
CLOSE WINDOW : Untitled :: Doc : 1
SWITCH TO WINDOW : Notepad : 0
SWITCH TO WINDOW : Window :: With :: Colons : 1
IF WINDOW EXISTS : Notepad : 0
IF WINDOW EXISTS : *untitled* : 1
IF WINDOW IN FOCUS : Notepad : 0
IF WINDOW IN FOCUS : Chrome :: Canary : 1
WAIT FOR PROCESS : notepad.exe : appear : 5000 : 0
WAIT FOR PROCESS : chrome.exe : disappear : 10000 : 1
IF PROCESS EXISTS : notepad.exe : 0
IF PROCESS EXISTS : *code* : 1
MOVE WINDOW : Notepad : 0 : 0 : 100 : 50 : 800 : 600
MOVE WINDOW : Untitled :: - Notepad : 1 : 2 : 0 : 0 : 1024 : 768
MOVE WINDOW : Calculator : 0 : 1 : 200 : 200 : 400 : 300
