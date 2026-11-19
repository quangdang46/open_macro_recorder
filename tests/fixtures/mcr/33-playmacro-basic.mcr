COMMENT : PLAY MACRO filename field variants; referenced files need not exist at parse level
PLAY MACRO : submacro.mcr
PLAY MACRO : my macro with spaces.mcr
PLAY MACRO : ..\shared\utils.mcr
PLAY MACRO : C:\Macros\cleanup-extra.mcr
PLAY MACRO : does-not-exist-33.mcr
COMMENT : only array[1] is read - extra fields are ignored (C# MacroCommand.cs:502)
PLAY MACRO : extra-args.mcr : ignored arg one : ignored arg two
COMMENT : trailing " :" is stripped before the field split
PLAY MACRO : trailing-sep.mcr :
COMMENT : a filename containing " : " is silently truncated at the separator
PLAY MACRO : weird : name.mcr
250 : PLAY MACRO : delayprefixed.mcr
