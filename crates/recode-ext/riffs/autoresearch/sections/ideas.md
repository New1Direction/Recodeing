# What to try

Order ideas by expected gain, divided by effort and risk. Usually:

1. **Bugs and waste**: something computed twice, a wrong constant, a feature that is ignored, data read badly.
2. **The largest group of errors**: sort the failures, name the biggest group, fix its cause.
3. **A better method**: a different algorithm or representation, not a different constant. This is where big gains are.
4. **Constants**: search them with a script in one trial, coarse and then fine, on data that is not the final check. Do not spend a trial per value.
5. **Combinations**: add back near misses one at a time, once the main effect is in.

Stuck? Work out the best possible score (perfect answers on what the input allows, or the time of the unavoidable work). If you are near it, stop. Otherwise look at five single failures by hand; they usually show one cause. Try removing things: a part that does not help hides what does.

Write each hypothesis so it can fail: "Names differ in accents, which causes about 40 of the 120 misses, so folding accents should gain about 3 points." If the gain is far from the prediction, your picture is wrong; fix that first.
