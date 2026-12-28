---- MODULE Inductive ----
EXTENDS Naturals
VARIABLE x
TypeOK == x \in 0..5
Inv == TypeOK /\ x # 3
Next == x' = IF x = 5 THEN 0 ELSE x + 1
ISpec == Inv /\ [][Next]_x
====
