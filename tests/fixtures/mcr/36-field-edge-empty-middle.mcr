TYPE TEXT :  : tailignored
OPEN FILE : app.exe :  : 0
SET CLIPBOARD :  : 0 : p
Mouse : 10 : 20 : Click :  : 0
Keyboard : A : KeyPress :  : extra
REPEAT : 4 :  :  : mid : 0 : 0
WAIT FOR USER : 88 : 3 :  : 1000
IF CLIPBOARD EQUALS :  : 1 : 2
FIND PIXEL : 255 :  :  : 1 : 2 : 3 : 4
IF PIXEL FOUND : 255 : 0 : 1 : 10 : 20 : 30 : 40 : extra
