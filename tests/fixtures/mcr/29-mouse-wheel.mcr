COMMENT : WheelDelta is stored in click units; playback sends WheelDelta * WHEEL_DELTA(120)
Mouse : 100 : 200 : Wheel : 1 : 0 : 0
Mouse : 101 : 201 : Wheel : -1 : 0 : 0
Mouse : 102 : 202 : Wheel : 2 : 0 : 0
Mouse : 103 : 203 : Wheel : -3 : 0 : 0
Mouse : 104 : 204 : Wheel : 0 : 0 : 0
Mouse : 105 : 205 : Wheel : 120 : 0 : 0
Mouse : 106 : 206 : Wheel : -120 : 1 : 0
Mouse : 107 : 207 : Wheel : 2147483647 : 0 : 0
Mouse : 108 : 208 : Wheel : -2147483648 : 0 : 0
Mouse : R50 : 60 : Wheel : 4 : 0 : 2
Mouse : C-10 : 20 : Wheel : -5 : 1 : 0
COMMENT : numeric 522 resolves to Wheel and still requires array[4]
Mouse : 109 : 209 : 522 : 6 : 0 : 0
COMMENT : HorizontalWheel never stores a delta - array[4] is ignored like every non-Wheel event
Mouse : 110 : 210 : HorizontalWheel : -9 : 0 : 0
Mouse : 111 : 211 : HorizontalWheel : 42 : 0 : 1
