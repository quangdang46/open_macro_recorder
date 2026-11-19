DELAY : 100 :
TYPE TEXT : trailing strip :
OPEN FILE : app.exe : args :
SET CLIPBOARD : note : 0 :
GOTO : done :
WAIT FOR : win title : appear :
WAIT FOR PROCESS : proc : disappear :
IF WINDOW EXISTS : title only :
IF WINDOW IN FOCUS : focus title :
IF CLIPBOARD EQUALS : clip text : 1 :
SHUTDOWN : 2 :
COMMENT : payload keeps trailing :
LABEL : lbl :
