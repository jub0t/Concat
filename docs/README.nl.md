<p align="center">
  <img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/concat-mark-dark.png" alt="Concat" width="100" />
</p>

<h1 align="center">Concat</h1>
<h3 align="center">De gratis, open-source en cross-platform video-editor.</h3>

<div align="center">

<img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/editor.png" alt="Concat editor" width="100%" />

<p align="center">
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/github/downloads/jub0t/concat/total?style=flat&logo=github&logoColor=F8F8F8&label=Downloads&labelColor=212123&color=0568FD" alt="Total Downloads" /></a>
  <a href="https://github.com/jub0t/Concat/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/jub0t/Concat/ci.yml?style=flat&logo=githubactions&logoColor=F8F8F8&label=Build&labelColor=000000" alt="Build Status" /></a>
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/badge/Version-0.2.14-0568FD?style=flat&logo=semver&logoColor=F8F8F8&labelColor=212123" alt="Concat Version 0.2.14" /></a>
  <a href="https://discord.gg/DVuPfpXfqP"><img src="https://img.shields.io/badge/Discord-Join%20the%20server-5865F2?style=flat&logo=discord&logoColor=F8F8F8&labelColor=000000" alt="Join Concat Discord" /></a>
  <a href="../LICENSE"><img src="https://img.shields.io/badge/License-AGPL%20v3-0568FD?style=flat&logo=gnu&logoColor=F8F8F8&labelColor=212123" alt="License: AGPL-3.0-or-later" /></a>
</p>

<p align="center">
  <a href="https://www.star-history.com/jub0t/concat"><img src="https://api.star-history.com/badge?repo=jub0t/concat&type=rank" alt="Star History Rank" height="62" /></a>
  <a href="https://concatapp.com/"><img src="../assets/download_button.svg" alt="Download Concat" width="251" /></a>
  <a href="https://trendshift.io/repositories/191379?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-191379" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/191379" alt="jub0t%2FConcat | Trendshift" width="250" height="55"/></a>
</p>

[🇬🇧 English](../README.md) · [🇩🇪 Deutsch](README.de.md) · [🇪🇸 Español](README.es.md) · [🇫🇷 Français](README.fr.md) · [🇮🇹 Italiano](README.it.md) · **🇳🇱 Nederlands** · [🇵🇱 Polski](README.pl.md) · [🇧🇷 Português (Brasil)](README.pt-BR.md) · [🇷🇺 Русский](README.ru.md) · [🇺🇦 Українська](README.uk.md) · [🇹🇷 Türkçe](README.tr.md) · [🇦🇿 Azərbaycanca](README.az.md) · [🇭🇷 Hrvatski](README.hr.md) · [🇭🇺 Magyar](README.hu.md) · [🇮🇩 Bahasa Indonesia](README.id.md) · [🇻🇳 Tiếng Việt](README.vi.md) · [🇹🇭 ไทย](README.th.md) · [🇯🇵 日本語](README.ja.md) · [🇰🇷 한국어](README.ko.md) · [🇨🇳 简体中文](README.zh-Hans.md) · [🇹🇼 繁體中文](README.zh-TW.md) · [🇸🇦 العربية](README.ar.md) · [🇮🇱 עברית](README.he.md) · [🇮🇷 فارسی](README.fa.md) · [🇮🇳 हिन्दी](README.hi.md) · [🇵🇰 اردو](README.ur.md) · [🇧🇩 বাংলা](README.bn.md)

> Vertaald uit de Engelse README van 11 oktober 2026. De Engelse versie is degene die actueel wordt gehouden.

## Betaalde sponsors

<table width="100%">
  <tr>
    <td align="center">
      <a href="https://proxyon.io/?ref=RyT0teOs"><img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/proxyon_sponsor_logo.png" alt="Proxyon" width="80" /></a><br />
      <a href="https://proxyon.io/?ref=RyT0teOs"><b>Proxyon</b></a><br />
      <sub>Pay-as-you-go-proxy’s voor ontwikkelaars<br />Gebruik code <code>JUB0T</code> voor 20% korting</sub>
    </td>
  </tr>
</table>

</div>

> [!IMPORTANT]
> **De officiële website van Concat is [concatapp.com](https://concatapp.com/).** Officiële builds komen alleen van daar en van [GitHub Releases](https://github.com/jub0t/Concat/releases). Concat is gratis en heeft geen advertenties, dus een kopie die geld kost of advertenties toont, komt niet van ons.

## Over Concat

Concat is een gratis, open-source video-editor voor macOS, Windows, Linux en Android. Het doet wat de meeste montages nodig hebben: automatische ondertitels, stem isoleren, tekst-naar-spraak, achtergrond verwijderen, animaties en keyframes, effecten en titels, monteren op meerdere sporen, exporteren in 4K. En dat zonder addertjes onder het gras: geen watermerk, geen account, geen abonnement, geen upload.

Alles draait lokaal, op een native Rust-engine met een GPU-compositor. Installeren, beeldmateriaal erin slepen, knippen. De AI-modellen voor ondertitels, stemmen en uitsnijden download je één keer via Instellingen, daarna werken ze offline. Je beeldmateriaal verlaat je schijf nooit.

**Geschikt voor:** TikTok, Reels en Shorts, YouTube-video’s, tutorials en schermopnames, podcastfragmenten, memes.

**Ook voor machines:** een JSON-RPC-API, zodat ook scripts en AI-agents er video mee kunnen knippen.

## Hoogtepunten

- 🚫 **Geen watermerken. Geen account. Geen betaalmuur.** Nooit.
- 🔒 **100% lokaal.** Er wordt niets geüpload, ook de AI niet. Werkt offline.
- 💬 **Automatische ondertitels.** In de taal die je spreekt, gemaakt op je eigen machine, opgemaakt en meteen op de tijdlijn.
- 🎤 **Stem isoleren.** Haal een stem uit de muziek of de ruis, of haal hem juist weg, elk deel op zijn eigen niveau.
- 🗣️ **Tekst-naar-spraak + stemklonen.** Een gratis lokale stem, of elke stem uit een paar seconden opname. Op desktop.
- 🧍 **Achtergrond verwijderen, chromakey en maskers.** Mensen en objecten worden voor je uitgesneden, een greenscreen die zichzelf keyt, en een stapel maskers op elke clip, elk met een eigen modus en eigen keyframes.
- 🌀 **In-, uit- en lusanimaties.** Voor clips, afbeeldingen, titels en vormen. Elke animatie speelt af op zijn kaart voordat je kiest.
- ✨ **100+ effecten, filters en overgangen, 25 geluidseffecten.** Filmische looks, schokken en impacts, retro, wipes, alles live in de preview. Een overgang is een clip die je net als elke andere verplaatst en trimt.
- 🎞️ **Keyframes.** Positie, schaal, grootte, rotatie, dekking, volume, effectparameters. Curve-editor ingebouwd.
- 🏃 **Snelheidsrampen en -curves.** Constant of getekend, vloeiend of recht. Stilstaande beelden en achteruit.
- 🪄 **Verbeteren en Stabiliseren.** Zachte of oude beelden herstellen, tot 2K. Een bevend shot rustig krijgen.
- ✂️ **Snel knippen, exact knippen.** Splitsen, trimmen, ripple, samenvoegen, gekoppelde ondertitels en overlays, een magnetische tijdlijn als je wilt. Elke snede valt op het frame, hetzelfde in de preview en in de export.
- 🎚️ **Meerdere sporen, meerdere tijdlijnen.** Stapel video, stilstaande beelden, titels en vormen op zoveel sporen als je wilt. Meerdere montages in één project. Overvloeimodi, bijsnijden, spiegelen.
- 📝 **Titels en vormen.** Lettertypen, rand, schaduw, achtergrondplaten, kleuren-emoji en voorinstellingen voor Arabisch, Chinees, Hindi, Thai en acht andere talen. Vormen met verlopen, sterren, omlijningen en schaduwen.
- 🎙️ **Voice-over en stemopschoning met één schakelaar.** Neem op over je montage heen. Ruis weghalen, stem verbeteren, volume gelijktrekken. Plus eekhoorn, robot, telefoon en vrienden.
- 📤 **Exporteren.** H.264, HEVC, AV1, met de eigen encoder van je computer. Tot 4K 60, 10-bits kleur.
- ⚡ **Snel.** Proxy’s ingebouwd, zodat 4K soepel scrubt. Titels worden getekend op elke kern, en elk effect is klaar zodra het venster opent.
- 🛟 **Blijft werken op elke machine.** Als de grafische chip het opgeeft, blijft de preview tekenen.
- 🤖 **Scriptbaar.** Een JSON-RPC-API waarmee scripts en AI-agents video kunnen knippen. Een build vanaf de broncode voegt een opdrachtregeltool toe.
- 🖥️ **macOS, Windows, Linux, Android.** 27 talen. Dezelfde app, dezelfde projectbestanden.

## Downloaden

Twee manieren:

1. **[De website](https://concatapp.com/)** geeft je de juiste build voor je computer. Begin hier.
2. **[GitHub Releases](https://github.com/jub0t/Concat/releases)** heeft elke build voor elk platform, met installers, pakketten en checksums. Voor als je zelf wilt kiezen.

Concat is in **bèta**: het werkt, maar er zitten nog ruwe randjes aan. [Laat het weten](https://github.com/jub0t/Concat/issues) als je er een tegenkomt.

**Platforms**

- ✅ **Windows** · x86_64 (ARM-builds zijn gepauzeerd, zie [#326](https://github.com/jub0t/Concat/issues/326)). Een setup en een `.msi`. Als SmartScreen een niet-ondertekende build tegenhoudt: **Meer informatie** › **Toch uitvoeren**
- ✅ **macOS** · Intel en Apple silicon. Als macOS een niet-ondertekende build niet wil openen: `xattr -dr com.apple.quarantine /Applications/Concat.app`
- ✅ **Linux** · x86_64 en ARM. `.deb`, `.rpm`, `.AppImage` en een Arch-pakket. Ook als Flatpak op **[Flatpark](https://flatpark.org/apps/app.concat.editor/)**, een Flatpak-remote uit de community die de x86_64-`.deb` van elke release verpakt en met elke release meegaat
- ✅ **Android** · telefoons en tablets

✅ Ondersteund · 🚧 In ontwikkeling · 🧪 Nog te testen

**Systeemvereisten** en de groottes van de optionele modellen staan op [de website](https://concatapp.com/guides/system-requirements).

**[Code signing policy](../CODE_SIGNING.md)**

## Bijdragen

> [!IMPORTANT]
> De beste manier om bij te dragen is een build van de [Releases](https://github.com/jub0t/Concat/releases)-pagina te halen en die te gebruiken: zoek uit waar hij stukgaat, en zeg wat er beter kan.
>
> Klaar om code te schrijven? [CONTRIBUTING.md](../CONTRIBUTING.md) beschrijft de installatie, de indeling van de broncode, de controles die je moet draaien en onder welke licentie bijdragen vallen. Stuur je Concat aan vanuit een script, een service of een agent? [De ontwikkelaarsdocumentatie](https://concatapp.com/docs) beschrijft de Concat-API en het transport ervan: JSON-RPC. In [deze Discussion](https://github.com/jub0t/Concat/discussions/3) werd het project aangekondigd.
> 
> Bijdragers kunnen een `@Contributor`-rol krijgen op de Discord-server: vraag er gewoon om.

## Sterrengeschiedenis

<a href="https://www.star-history.com/?repos=jub0t%2Fconcat&type=date&releases=&legend=bottom-right">
 <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=jub0t/concat&type=date&legend=bottom-right" />
</a>

## Bijdragers

<a href="https://github.com/jub0t/Concat/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=jub0t/concat">
</a>

## DMCA

Als je denkt dat iets in deze repository, in de releases ervan, of in een pakket of model dat ermee wordt verspreid inbreuk maakt op jouw auteursrecht, stuur dan een e-mail naar [jub0trd@gmail.com](mailto:jub0trd@gmail.com) met een beschrijving van het werk waarvan je de rechthebbende bent, een link naar de plek waar het inbreukmakende materiaal hier staat, je contactgegevens, een verklaring dat je te goeder trouw meent dat het gebruik niet is toegestaan door jou, je vertegenwoordiger of de wet, en een verklaring, op straffe van meineed, dat de melding juist is en dat je de rechthebbende bent of bevoegd bent namens de rechthebbende op te treden, ondertekend met je handgeschreven of elektronische handtekening. Geldige meldingen worden snel afgehandeld, en iedereen van wie materiaal is verwijderd, kan een tegenmelding (counter-notice) naar hetzelfde adres sturen.
