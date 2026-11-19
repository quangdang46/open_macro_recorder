DELAY : 1
COMMENT : case sweep
delay : 5
type text : x
wait for : x : appear : 0 : 0
if window exists : x : 0
open website : u
find pixel : 1 : 0
run csharp : x
set clipboard : t
goto : x
repeat : 2 : 0 : 0 :  : 0 : 0
endif
else
breakpoint
paste
keyboard : A : KeyPress
message box : x
shutdown : 1
move window : x : 0 : 0 : 1 : 2 : 3 : 4
wait for cursor : 1
DeLaY : 2
MoUsE : 1 : 2 : Click : 0 : 0 : 0
EndIf
RePeAt : 1 : 0 : 0 :  : 0 : 0
