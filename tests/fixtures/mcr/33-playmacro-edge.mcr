COMMENT : PLAY MACRO parser edge cases
play macro : lowercase.mcr
PLAY MACRO :  leading-space-name.mcr
REPEAT : 2 : 0 : 0 :  : 0 : 0
PLAY MACRO : in-repeat.mcr
ENDREPEAT
IF FILE EXISTS : probe.txt
PLAY MACRO : in-if.mcr
ENDIF
PLAY MACRO : same-file-twice.mcr
PLAY MACRO : same-file-twice.mcr
