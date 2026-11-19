COMMENT : WAIT FOR window-caption forms: regex/plain titles and :: escapes (22-wait-window-titles)
WAIT FOR : Untitled - Notepad : appear : 5000 : 0
WAIT FOR : .*error.* : appear : 0 : 1
WAIT FOR : ^Notepad$ : disappear : 1000 : 1
WAIT FOR : [A-Z].* - Document : appear : 2000 : 1
WAIT FOR : My Doc :: Title : appear : 10000 : 0
WAIT FOR : a :: b :: c : disappear : 0 : 0
WAIT FOR : title.with.dots-and_dashes_123 : appear : 0 : 0
WAIT FOR : : leading colon : appear : 0 : 0
WAIT FOR : caption with spaces : Appear : 250 : 1
