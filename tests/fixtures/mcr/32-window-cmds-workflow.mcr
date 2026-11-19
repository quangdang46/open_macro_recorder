150 : SWITCH TO WINDOW : Untitled :: - Notepad : 0
IF WINDOW IN FOCUS : .*Notepad.* : 1
MOVE WINDOW : Untitled :: - Notepad : 0 : 0 : 50 : 50 : 900 : 650
ENDIF
200 : CLOSE WINDOW : * :: unsaved :: - Notepad : 1
IF WINDOW EXISTS : Calculator : 0
SWITCH TO WINDOW : Calculator : 1
MOVE WINDOW : Calculator : 0 : 1 : 0 : 0 : 300 : 200
ENDIF
IF WINDOW IN FOCUS : Untitled :: - Notepad : 0
100 : CLOSE WINDOW : Notepad : 0
ENDIF
