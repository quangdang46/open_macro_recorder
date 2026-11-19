Mouse : 1 : 2 : 512 : 0 : 0 : 0
Mouse : 3 : 4 : -1 : 0 : 0 : 0
Mouse : 5 : 6 : 999 : 0 : 0 : 0
Mouse : R10 : 20 : Click : 0 : 0 : 0
 250 : DELAY : 10
DELAY : -50
DELAY : 5 : 0 : 999
WAIT FOR USER : x : y : 1 : 0
WAIT FOR : t : appear
WAIT FOR : t : appear : -5000 : 0
REPEAT : 5 : 0 : 0 : p : 1
IF PIXEL COLOR EQUALS : R10 : 20 : 255 : 0
IF PIXEL COLOR EQUALS : 10 : 20 : 255 : 1
OPEN FILE : app.exe
SET CLIPBOARD : text
IF CLIPBOARD EQUALS : x : 1
SHUTDOWN : 0
SHUTDOWN : 99
MOVE WINDOW : X : 0 : 9 : 0 : 0 : 100 : 100
IF WINDOW EXISTS : a :: b : 1
GOTO : my label
Keyboard : A : BogusEvent
Keyboard : Back : KeyPress
Keyboard : a : KeyPress
