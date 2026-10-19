# Fonts

[Inter](https://rsms.me/inter/) 4.1 by Rasmus Andersson, static Regular / Medium / SemiBold / Bold
from the release's `extras/ttf`. Licensed under the SIL Open Font License 1.1
(`Inter-LICENSE.txt`), which allows bundling it with GPL-3.0 software.

vuna uses it as the default font for Latin letters and digits; characters it lacks (Japanese and
other scripts) fall back to the system's fonts.

## Modification

The enclosed characters (circled digits and letters, ① to ⑨ and Ⓐ to ⓩ, and the like) were taken out
of the four Inter files' character maps. Inter has only the first nine circled digits, drawn
1.4 em wide, so ① looked far larger than ⑩ and later ones, which come from the system's Japanese
font. Without them the whole run is set in one font. Nothing else in the files was changed.
