COMMENT : kitchen sink macro — exercises many command types in one file
LABEL : start
DELAY : 250
Mouse : 640 : 400 : Move : 0 : 0 : 0
Mouse : 640 : 400 : Click : 0 : 0 : 0
Keyboard : ControlLeft : KeyDown
Keyboard : C : KeyPress
Keyboard : ControlLeft : KeyUp
DELAY : 100
TYPE TEXT : hello{#crlf#}world :: !
SET CLIPBOARD : sink clipboard : 0 : 
IF CLIPBOARD EQUALS : sink clipboard : 0 : 0
MESSAGE BOX : clipboard matched
ELSE
MESSAGE BOX : clipboard did not match
ENDIF
CLEAR CLIPBOARD
PASTE
OPEN WEBSITE : https://example.com
OPEN FILE : notepad.exe :  : 0
IF FILE EXISTS : C:\Windows\notepad.exe
SWITCH TO WINDOW : Notepad : 0
CLOSE WINDOW : Notepad : 0
WAIT FOR : Untitled - Notepad : appear : 5000 : 0
IF WINDOW EXISTS : *Notepad* : 1
IF WINDOW IN FOCUS : Notepad : 0
WAIT FOR PROCESS : notepad.exe : appear : 3000 : 0
IF PROCESS EXISTS : notepad.exe : 0
IF PIXEL COLOR EQUALS : 100 : 100 : 0 : 0
IF PIXEL FOUND : 255 : 0 : 1 : 0 : 0 : 100 : 100
FIND PIXEL : 255 : 0 : 1 : 50 : 50 : 200 : 200
MOVE WINDOW : Untitled - Notepad : 0 : 0 : 10 : 10 : 800 : 600
REPEAT : 2 : 0 : 0 :  : 0 : 0
INCREMENT CLIPBOARD : 1
IF ITERATION EQUALS : 1 : 0
TYPE TEXT : iteration one
ENDIF
ENDREPEAT
IF MESSAGE : continue?
GOTO : finish
ELSE
GOTO : start
ENDIF
LABEL : finish
TYPE ENVIRONMENT : USERNAME
TYPE DATE : yyyy-MM-dd
INCREMENT CLIPBOARD : 1
WAIT FOR USER : 88 : 3 : 1 : 60000
PAUSE PLAYBACK
BREAKPOINT
PLAY MACRO : C:\Macros\cleanup.mcr
SHUTDOWN : 4
