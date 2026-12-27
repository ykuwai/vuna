# Code signing policy

This is about the Windows installer and program that vuna publishes on [GitHub](https://github.com/ykuwai/vuna/releases). **They are not signed yet.** vuna is going to apply to SignPath Foundation, which signs open source programs for free. Once vuna is accepted, this applies.

> Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

macOS and the Microsoft Store do not depend on this. The macOS version is signed with an Apple Developer ID and notarized by Apple, and Microsoft signs what comes from its Store.

## What gets signed

Only what this repository's [release workflow](../.github/workflows/release.yml) builds on GitHub from the source of a version tag. No file built on somebody's own computer is signed. libmpv and the other libraries that come with vuna are made by others and keep the state in which they were published ([libmpv.md](libmpv.md)).

## Who does what

| Role | Who |
| --- | --- |
| Authors, who change the source | [ykuwai](https://github.com/ykuwai) |
| Reviewers, who check every change that others send in | [ykuwai](https://github.com/ykuwai) |
| Approvers, who allow the signing of each release by hand | [ykuwai](https://github.com/ykuwai) |

## Privacy

vuna has no accounts, no advertising and no tracking. The [privacy policy](privacy.md) lists every time vuna uses the network, what it sends, and how to turn it off.

## Uninstalling

On Windows, open Settings, Apps, Installed apps, choose vuna and then Uninstall. The [privacy policy](privacy.md#what-stays-on-your-computer) names the folders that hold your library and settings, in case you want to delete those too.

## Something looks wrong

If a file signed for vuna behaves badly or seems to come from somewhere else, please report it as [SECURITY.md](../SECURITY.md) explains.
