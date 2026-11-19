LABEL : parent_start
COMMENT : parent inlines 33-playmacro-child.mcr; duplicate LABEL names collide at collection level (first wins)
PLAY MACRO : 33-playmacro-child.mcr
LABEL : shared_name
GOTO : parent_end
LABEL : parent_end
COMMENT : missing referenced file is graceful - GetCommandsCollection returns an empty list
PLAY MACRO : missing-child-33.mcr
