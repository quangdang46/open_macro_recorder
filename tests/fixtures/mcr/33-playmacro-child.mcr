LABEL : child_entry
COMMENT : inlined child for 33-playmacro-parent.mcr; LABEL/GOTO get #ext<N> suffixes at collection level
DELAY : 10
Keyboard : A : KeyPress
LABEL : shared_name
GOTO : child_exit
LABEL : child_exit
COMMENT : child also nests a PLAY MACRO - collection inlining recurses
PLAY MACRO : 33-playmacro-basic.mcr
