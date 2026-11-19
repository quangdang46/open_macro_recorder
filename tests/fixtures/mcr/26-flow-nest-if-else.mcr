IF MESSAGE : run the nested condition checks?
IF WINDOW EXISTS : Notepad : 0
IF PROCESS EXISTS : notepad.exe : 0
IF CLIPBOARD EQUALS : ready : 0 : 0
MESSAGE BOX : every condition matched
ELSE
MESSAGE BOX : clipboard text differed
ENDIF
ELSE
MESSAGE BOX : process not running
ENDIF
ELSE
MESSAGE BOX : window not found
ENDIF
ELSE
MESSAGE BOX : user declined
ENDIF
IF WINDOW IN FOCUS : My App :: Special : 1
IF PIXEL COLOR EQUALS : R10 : 20 : 255 : 0
IF PIXEL FOUND : 16711680 : 0 : 1 : 10 : 20 : 110 : 220
IF FILE EXISTS : C:\\temp\\*.tmp
MESSAGE BOX : deep mixed nesting satisfied
ELSE
MESSAGE BOX : pixel or file check failed
ENDIF
ENDIF
ENDIF
ENDIF
IF PIXEL FOUND : 255 : 1
MESSAGE BOX : minimal pixel found form
ENDIF
