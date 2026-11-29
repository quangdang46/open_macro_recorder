PLAY MACRO : dir :: sub.mcr
OPEN FILE : app :: name.exe : arg :: val : 1
REPEAT : 2 : 1 : 0 : pr :: mpt : 0 : 0
ENDREPEAT
SET CLIPBOARD : t : 1 : pr :: mpt
GOTO : lbl :: x
LABEL : lbl :: x
DELAY : 1
