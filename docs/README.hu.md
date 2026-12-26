<p align="center">
  <img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/concat-mark-dark.png" alt="Concat" width="100" />
</p>

<h1 align="center">Concat</h1>
<h3 align="center">Ingyenes, nyílt forráskódú videovágó minden platformra.</h3>

<div align="center">

<img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/editor.png" alt="Concat editor" width="100%" />

<p align="center">
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/github/downloads/jub0t/concat/total?style=flat&logo=github&logoColor=F8F8F8&label=Downloads&labelColor=212123&color=0568FD" alt="Total Downloads" /></a>
  <a href="https://github.com/jub0t/Concat/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/jub0t/Concat/ci.yml?style=flat&logo=githubactions&logoColor=F8F8F8&label=Build&labelColor=000000" alt="Build Status" /></a>
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/badge/Version-0.2.15-0568FD?style=flat&logo=semver&logoColor=F8F8F8&labelColor=212123" alt="Concat Version 0.2.15" /></a>
  <a href="https://discord.gg/DVuPfpXfqP"><img src="https://img.shields.io/badge/Discord-Join%20the%20server-5865F2?style=flat&logo=discord&logoColor=F8F8F8&labelColor=000000" alt="Join Concat Discord" /></a>
  <a href="../LICENSE"><img src="https://img.shields.io/badge/License-AGPL%20v3-0568FD?style=flat&logo=gnu&logoColor=F8F8F8&labelColor=212123" alt="License: AGPL-3.0-or-later" /></a>
</p>

<p align="center">
  <a href="https://www.star-history.com/jub0t/concat"><img src="https://api.star-history.com/badge?repo=jub0t/concat&type=rank" alt="Star History Rank" height="62" /></a>
  <a href="https://trendshift.io/repositories/191379?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-191379" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/191379/daily?language=Rust" alt="jub0t%2FConcat | Trendshift" width="250" height="55"/></a>
  <a href="https://concatapp.com/"><img src="../assets/download_button.svg" alt="Download Concat" width="251" /></a>
</p>

[🇬🇧 English](../README.md) · [🇩🇪 Deutsch](README.de.md) · [🇪🇸 Español](README.es.md) · [🇫🇷 Français](README.fr.md) · [🇮🇹 Italiano](README.it.md) · [🇳🇱 Nederlands](README.nl.md) · [🇵🇱 Polski](README.pl.md) · [🇧🇷 Português (Brasil)](README.pt-BR.md) · [🇷🇺 Русский](README.ru.md) · [🇺🇦 Українська](README.uk.md) · [🇹🇷 Türkçe](README.tr.md) · [🇦🇿 Azərbaycanca](README.az.md) · [🇭🇷 Hrvatski](README.hr.md) · **🇭🇺 Magyar** · [🇮🇩 Bahasa Indonesia](README.id.md) · [🇻🇳 Tiếng Việt](README.vi.md) · [🇹🇭 ไทย](README.th.md) · [🇯🇵 日本語](README.ja.md) · [🇰🇷 한국어](README.ko.md) · [🇨🇳 简体中文](README.zh-Hans.md) · [🇹🇼 繁體中文](README.zh-TW.md) · [🇸🇦 العربية](README.ar.md) · [🇮🇱 עברית](README.he.md) · [🇮🇷 فارسی](README.fa.md) · [🇮🇳 हिन्दी](README.hi.md) · [🇵🇰 اردو](README.ur.md) · [🇧🇩 বাংলা](README.bn.md)

> Az angol README-ből fordítva 2026. november 19-én. Az angol változat az, amelyet naprakészen tartunk.

## Fizetett szponzorok

<table width="100%">
  <tr>
    <td align="center">
      <a href="https://proxyon.io/?ref=RyT0teOs"><img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/proxyon_sponsor_logo.png" alt="Proxyon" width="80" /></a><br />
      <a href="https://proxyon.io/?ref=RyT0teOs"><b>Proxyon</b></a><br />
      <sub>Használatalapú proxyk fejlesztőknek<br />A <code>JUB0T</code> kóddal 20% kedvezmény jár</sub>
    </td>
  </tr>
</table>

</div>

> [!IMPORTANT]
> **A Concat hivatalos weboldala a [concatapp.com](https://concatapp.com/).** Hivatalos kiadások csak onnan és a [GitHub Releases](https://github.com/jub0t/Concat/releases) oldalról származnak. A Concat ingyenes és reklámmentes, így egy fizetős vagy reklámokat mutató példány nem tőlünk származik.

## A projektről

A Concat ingyenes, nyílt forráskódú videovágó macOS-re, Windowsra, Linuxra és Androidra. Lefedi, amire a legtöbb vágáshoz szükség van: automatikus feliratok, hangleválasztás, szövegfelolvasás, háttér-eltávolítás, animációk és kulcskockák, effektek és címek, többsávos vágás, 4K-s exportálás. Nincs apró betű: nincs vízjel, nincs fiók, nincs előfizetés, nincs feltöltés.

Minden helyben fut, egy natív Rust motoron, GPU-s kompozitorral. Telepítsd, húzd be a felvételeket, vágj. A feliratokhoz, hangokhoz és kivágáshoz használt MI-modellek egyszer töltődnek le a Beállításokból, utána offline működnek. A felvételeid sosem hagyják el a lemezedet.

**Jó ehhez:** TikTok, Reels és Shorts, YouTube-videók, oktatóanyagok és képernyőfelvételek, podcastrészletek, mémek.

**És gépeknek is:** JSON-RPC API, így szkriptek és MI-ügynökök is vághatnak vele videót.

## Kiemelt funkciók

- 🚫 **Nincs vízjel. Nincs fiók. Nincs fizetés.** Soha.
- 🔒 **100%-ban helyi.** Semmi nem töltődik fel, a MI sem. Offline is működik.
- 💬 **Automatikus feliratok.** Azon a nyelven, amelyen beszélsz, a saját gépeden készülnek, formázva, egyenesen az idővonalra.
- 🎤 **Hangleválasztás.** Emeld ki a hangot a zenéből vagy a zajból, vagy vedd ki belőle, mindegyik részt a saját szintjén.
- 🗣️ **Szövegfelolvasás + hangklónozás.** Ingyenes helyi hang, vagy bármilyen hang néhány másodpercnyi felvételből. Asztali gépen.
- 🧍 **Háttér-eltávolítás, chroma key és maszkok.** A személyeket és tárgyakat kivágja helyetted, a zöld háttér magától kulcsolódik, és minden klipen maszkok halma lehet, mindegyik saját móddal és kulcskockákkal.
- 🌀 **Be-, Ki- és Ismétlés-animációk.** Klipekhez, képekhez, címekhez és alakzatokhoz. Mindegyik lejátszódik a kártyáján, mielőtt kiválasztod.
- ✨ **Több mint 100 effekt, szűrő és áttűnés, 25 hangeffekt.** Filmes megjelenések, rázkódások és becsapódások, retró, törlések, mind élőben az előnézetben. Az áttűnés is klip, amelyet ugyanúgy mozgatsz és vágsz, mint bármelyik másikat.
- 🎞️ **Kulcskockák.** Pozíció, méretarány, méret, forgatás, átlátszatlanság, hangerő, effektparaméterek. Beépített görbeszerkesztő.
- 🏃 **Sebességrámpák és -görbék.** Állandó vagy rajzolt, lágy vagy egyenes. Kimerevítés és visszafelé lejátszás.
- 🪄 **Feljavítás és stabilizálás.** Állítsd helyre a homályos vagy régi felvételeket, akár 2K-ig. Nyugtass meg egy remegő snittet.
- ✂️ **Gyors vágás, pontos vágás.** Vágás, megvágás, ripple, egyesítés, összekapcsolt feliratok és rétegek, mágneses idővonal, ha szeretnéd. Minden vágás képkockára esik, ugyanúgy az előnézetben és az exportban.
- 🎚️ **Több sáv, több idővonal.** Videót, állóképeket, címeket és alakzatokat halmozhatsz annyi sávra, amennyire csak szeretnéd. Több vágás egy projektben. Keverési módok, körbevágás, tükrözés.
- 📝 **Címek és alakzatok.** Betűtípusok, körvonal, árnyék, háttérdobozok, színes emojik, és sablonok arab, kínai, hindi, thai és további nyolc nyelvhez. Alakzatok színátmenettel, csillagok, körvonalak és árnyékok.
- 🎙️ **Narráció és hangtisztítás egy kapcsolóval.** Vegyél fel hangot a vágásod fölé. Zajcsökkentés, hangjavítás, hangosság-normalizálás. Plusz mókus, robot, telefon és társaik.
- 📤 **Exportálás.** H.264, HEVC, AV1, a számítógéped saját kódolójával. Akár 4K 60, 10 bites szín.
- ⚡ **Gyors.** Beépített proxyk, így a 4K is akadásmentesen görgethető. A címek minden processzormagon rajzolódnak, és minden effekt kész, amint megnyílik az ablak.
- 🛟 **Bármilyen gépen tovább megy.** Ha a grafikus chip feladja, az előnézet akkor is rajzol tovább.
- 🤖 **Szkriptelhető.** JSON-RPC API, amellyel szkriptek és MI-ügynökök vághatnak videót. A forrásból fordított változat parancssori eszközt is ad.
- 🖥️ **macOS, Windows, Linux, Android.** 27 nyelv. Ugyanaz az alkalmazás, ugyanazok a projektfájlok.

## Letöltés

Két út:

1. **[A weboldal](https://concatapp.com/)** a számítógépednek megfelelő változatot adja. Itt kezdj.
2. **[GitHub Releases](https://github.com/jub0t/Concat/releases)** minden platformra minden változatot tartalmaz, telepítőkkel, csomagokkal és ellenőrzőösszegekkel. Ha magad szeretnél választani.

A Concat **béta**: működik, de még vannak durva szélei. [Szólj](https://github.com/jub0t/Concat/issues), ha belefutsz egybe.

**Platformok**

- ✅ **Windows** · x86_64 (az ARM-változatok szünetelnek, lásd [#326](https://github.com/jub0t/Concat/issues/326)). Telepítő és `.msi`. Ha a SmartScreen megállít egy aláíratlan változatot: **További információ** › **Futtatás mindenképp**
- ✅ **macOS** · Intel és Apple Silicon. Ha a macOS nem hajlandó megnyitni egy aláíratlan változatot: `xattr -dr com.apple.quarantine /Applications/Concat.app`
- ✅ **Linux** · x86_64 és ARM. `.deb`, `.rpm`, `.AppImage` és Arch-csomag. Flatpakként is elérhető a **[Flatparkon](https://flatpark.org/apps/app.concat.editor/)**, egy közösségi Flatpak-tárolóban, amely minden kiadás x86_64-es `.deb` csomagját becsomagolja, és együtt frissül vele
- ✅ **Android** · telefonok és táblagépek

✅ Támogatott · 🚧 Fejlesztés alatt · 🧪 Tesztelésre

A **rendszerkövetelmények** és az opcionális modellek mérete a [weboldalon](https://concatapp.com/guides/system-requirements) található.

**[Code signing policy](../CODE_SIGNING.md)**

## Közreműködés

> [!IMPORTANT]
> A legjobb módja a közreműködésnek, ha letöltesz egy változatot a [Releases](https://github.com/jub0t/Concat/releases) oldalról, és használod: megtalálod, hol törik el, és elmondod, hol lehetne jobb.
>
> Készen állsz kódot írni? A [CONTRIBUTING.md](../CONTRIBUTING.md) leírja a beállítást, a forrásfa felépítését, a futtatandó ellenőrzéseket és a hozzájárulások licencelését. Szkriptből, szolgáltatásból vagy ügynökből vezérled a Concatot? A [fejlesztői dokumentáció](https://concatapp.com/docs) bemutatja a Concat API-t és átvitelét: JSON-RPC. [Ebben a beszélgetésben](https://github.com/jub0t/Concat/discussions/3) jelentették be a projektet.
> 
> A közreműködők kérhetik a `@Contributor` szerepet a Discord-szerveren: csak szólj.

## Csillagok története

<a href="https://www.star-history.com/?repos=jub0t%2Fconcat&type=date&releases=&legend=bottom-right">
 <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=jub0t/concat&type=date&legend=bottom-right" />
</a>

## Közreműködők

<a href="https://github.com/jub0t/Concat/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=jub0t/concat">
</a>

## DMCA

Ha úgy gondolod, hogy valami ebben a tárolóban, a kiadásaiban vagy az általa terjesztett csomagban vagy modellben sérti a szerzői jogodat, írj e-mailt a [jub0trd@gmail.com](mailto:jub0trd@gmail.com) címre, amelyben leírod a tulajdonodban lévő művet, megadod a hivatkozást arra a helyre, ahol a kifogásolt anyag itt megjelenik, a kapcsolattartási adataidat, egy nyilatkozatot arról, hogy jóhiszeműen úgy véled, a felhasználást sem te, sem a képviselőd, sem a jogszabály nem engedélyezte, valamint egy hamis nyilatkozat esetén büntetőjogi felelősséged tudatában tett nyilatkozatot arról, hogy az értesítés pontos, és te vagy a jogtulajdonos, vagy jogosult vagy a nevében eljárni, a saját kezű vagy elektronikus aláírásoddal ellátva. Az érvényes értesítéseket haladéktalanul feldolgozzuk, és bárki, akinek az anyagát eltávolították, ugyanerre a címre küldhet ellenértesítést.
