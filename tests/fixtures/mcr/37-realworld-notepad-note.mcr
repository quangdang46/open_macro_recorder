COMMENT : open notepad, type a meeting note, save it, close it
DELAY : 300
OPEN FILE : notepad.exe :  : 0
WAIT FOR : Untitled - Notepad : appear : 5000 : 0
IF WINDOW IN FOCUS : Untitled - Notepad : 0
300 : Mouse : 640 : 400 : Click : 0 : 0 : 0
DELAY : 150
TYPE TEXT : Meeting notes{#crlf#}Attendees: An, Binh, Chau{#crlf#}Action items:{#crlf#}- Send revised budget by Friday{#crlf#}- Book conference room for Monday{#crlf#}
250 : Keyboard : ControlLeft : KeyDown
250 : Keyboard : S : KeyPress
250 : Keyboard : ControlLeft : KeyUp
WAIT FOR : Save As : appear : 3000 : 0
400 : Mouse : 700 : 500 : Click : 0 : 0 : 0
DELAY : 200
TYPE TEXT : C:\Users\me\Documents\meeting-notes.txt
350 : Keyboard : Return : KeyPress
WAIT FOR : meeting-notes.txt - Notepad : appear : 4000 : 0
IF WINDOW EXISTS : meeting-notes.txt - Notepad : 0
500 : Keyboard : ControlLeft : KeyDown
500 : Keyboard : W : KeyPress
500 : Keyboard : ControlLeft : KeyUp
DELAY : 400
IF PROCESS EXISTS : notepad.exe : 0
CLOSE WINDOW : meeting-notes.txt - Notepad : 0
