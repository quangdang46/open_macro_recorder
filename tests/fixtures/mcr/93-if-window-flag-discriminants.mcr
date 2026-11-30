COMMENT : Remaining == "1" flag discriminants (iteration mod, window/process regex, WAIT FOR tails, pixel flags) + :: title escapes coexisting with junk flags (93-if-window-flag-discriminants)
IF ITERATION EQUALS : 1 : 2
IF ITERATION EQUALS : 2 : -1
IF ITERATION EQUALS : 3 : 01
IF WINDOW EXISTS : cap : 2
IF WINDOW IN FOCUS : cap : -1
IF PROCESS EXISTS : proc :: q : yes
WAIT FOR : cap : disappear : 0 : 2
WAIT FOR PROCESS : proc : appear : -1 : yes
CLOSE WINDOW : a :: b : 2
SWITCH TO WINDOW : x :: y :: z : -1
MOVE WINDOW : w :: v : yes : 0 : 1 : 2 : 3 : 4
IF PIXEL FOUND : 1 : 2 : -1 : 0 : 0 : 1 : 1
