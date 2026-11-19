IF WINDOW IN FOCUS : Notepad : 0
IF WINDOW IN FOCUS : Untitled :: - Notepad : 1
IF WINDOW IN FOCUS : .* - Google Chrome : 1
IF WINDOW IN FOCUS : A :: B : 0
IF WINDOW EXISTS : Calculator : 0
IF WINDOW EXISTS : .*Firefox.* : 1
IF WINDOW EXISTS : Windows Terminal : 0
IF WINDOW EXISTS : {#crlf#} : 0
IF WINDOW EXISTS : Calculator : 1
SWITCH TO WINDOW : Calculator : 0
ELSE
CLOSE WINDOW : Calculator : 0
ENDIF
