COMMENT : nightly backup - VPN on, mirror changed files, purge old archives, report
DELAY : 1000
RASCONNECT : Office VPN
DELAY : 3000
IF FILE EXISTS : \\fileserver\share\reports
COPY FILE : C:\Work\invoices\*.xlsx : \\fileserver\share\reports\invoices
COPY FILE : C:\Work\contracts\*.docx : \\fileserver\share\reports\contracts
COPY FILE : C:\Work\timesheets\*.csv : \\fileserver\share\reports\timesheets
ELSE
MESSAGE BOX : Could not reach the file server. Check the VPN connection.
ENDIF
IF FILE EXISTS : \\fileserver\share\archive\2024
DELETE FILE : \\fileserver\share\archive\2024\*.tmp
ENDIF
SET CLIPBOARD : backup finished
PASTE
WAIT FOR CURSOR
400 : Mouse : 300 : 200 : Click : 0 : 0 : 0
DELAY : 200
TYPE TEXT : copied invoices, contracts and timesheets to the share
600 : Keyboard : Return : KeyPress
IF MESSAGE : Show the backup summary now?
OPEN FILE : C:\Tools\backup-summary.txt :  : 0
ELSE
CLEAR CLIPBOARD
ENDIF
DELAY : 500
SHUTDOWN : 4
