# Terminal recording for the README, made with VHS (https://github.com/charmbracelet/vhs).
#
#   cargo build --release --example evaluate
#   vhs assets/engine-demo.tape
#
# It drives the real example against the real standard ruleset — nothing is
# staged — so the GIF cannot drift from what the engine actually decides. The
# three statements are the three answers the engine gives: Block with a fix,
# Allow, and one query that breaks several rules at once.
#
# `evaluate` is run from target/release so the recording shows the engine's
# latency and not cargo's. Re-record after a release: the ruleset version in the
# output is part of the point.

Output assets/engine-demo.gif

Require cargo

Set Shell bash
Set FontSize 17
Set Width 1120
Set Height 680
Set Padding 18
Set Theme "Catppuccin Mocha"
Set TypingSpeed 42ms

Hide
Type "export PATH=$PWD/target/release/examples:$PATH PS1='\n$ ' && clear"
Enter
Show

Sleep 700ms

Type "evaluate 'DELETE FROM users'"
Enter
Sleep 2600ms

Type "evaluate 'UPDATE users SET email = $1 WHERE id = 42'"
Enter
Sleep 2200ms

Type "evaluate 'DROP TABLE a; UPDATE accounts SET balance = 0'"
Enter
Sleep 3200ms
