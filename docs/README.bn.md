<p align="center">
  <img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/concat-mark-dark.png" alt="Concat" width="100" />
</p>

<h1 align="center">Concat</h1>
<h3 align="center">বিনামূল্যের, ওপেন-সোর্স ও ক্রস-প্ল্যাটফর্ম ভিডিও এডিটর।</h3>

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

[🇬🇧 English](../README.md) · [🇩🇪 Deutsch](README.de.md) · [🇪🇸 Español](README.es.md) · [🇫🇷 Français](README.fr.md) · [🇮🇹 Italiano](README.it.md) · [🇳🇱 Nederlands](README.nl.md) · [🇵🇱 Polski](README.pl.md) · [🇧🇷 Português (Brasil)](README.pt-BR.md) · [🇷🇺 Русский](README.ru.md) · [🇺🇦 Українська](README.uk.md) · [🇹🇷 Türkçe](README.tr.md) · [🇦🇿 Azərbaycanca](README.az.md) · [🇭🇷 Hrvatski](README.hr.md) · [🇭🇺 Magyar](README.hu.md) · [🇮🇩 Bahasa Indonesia](README.id.md) · [🇻🇳 Tiếng Việt](README.vi.md) · [🇹🇭 ไทย](README.th.md) · [🇯🇵 日本語](README.ja.md) · [🇰🇷 한국어](README.ko.md) · [🇨🇳 简体中文](README.zh-Hans.md) · [🇹🇼 繁體中文](README.zh-TW.md) · [🇸🇦 العربية](README.ar.md) · [🇮🇱 עברית](README.he.md) · [🇮🇷 فارسی](README.fa.md) · [🇮🇳 हिन्दी](README.hi.md) · [🇵🇰 اردو](README.ur.md) · **🇧🇩 বাংলা**

> ১১ অক্টোবর ২০২৬ তারিখের ইংরেজি README থেকে অনূদিত। ইংরেজি সংস্করণটিই নিয়মিত হালনাগাদ রাখা হয়।

## পেইড স্পনসর

<table width="100%">
  <tr>
    <td align="center">
      <a href="https://proxyon.io/?ref=RyT0teOs"><img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/proxyon_sponsor_logo.png" alt="Proxyon" width="80" /></a><br />
      <a href="https://proxyon.io/?ref=RyT0teOs"><b>Proxyon</b></a><br />
      <sub>ডেভেলপারদের জন্য ব্যবহার-অনুযায়ী-মূল্যের প্রক্সি<br /><code>JUB0T</code> কোড ব্যবহার করলে ২০% ছাড়</sub>
    </td>
  </tr>
</table>

</div>

> [!IMPORTANT]
> **Concat-এর অফিসিয়াল ওয়েবসাইট হলো [concatapp.com](https://concatapp.com/)।** অফিসিয়াল বিল্ড শুধু সেখান থেকে আর [GitHub Releases](https://github.com/jub0t/Concat/releases) থেকে পাওয়া যায়। Concat বিনামূল্যে এবং বিজ্ঞাপনমুক্ত, তাই যে কপির জন্য টাকা লাগে বা যেটা বিজ্ঞাপন দেখায় সেটা আমাদের নয়।

## পরিচিতি

Concat হলো macOS, Windows, Linux ও Android-এর জন্য একটি বিনামূল্যের, ওপেন-সোর্স ভিডিও এডিটর। বেশিরভাগ এডিটে যা লাগে, তার সবই এতে আছে: অটো-ক্যাপশন, কণ্ঠ আলাদা করা, টেক্সট-টু-স্পিচ, ব্যাকগ্রাউন্ড রিমুভ, অ্যানিমেশন ও কীফ্রেম, ইফেক্ট ও টাইটেল, মাল্টি-ট্র্যাক কাটিং, 4K এক্সপোর্ট। আর কোনো শর্ত ছাড়াই: না ওয়াটারমার্ক, না অ্যাকাউন্ট, না সাবস্ক্রিপশন, না আপলোড।

সবকিছু আপনার মেশিনেই চলে, GPU কম্পোজিটরসহ একটি নেটিভ Rust ইঞ্জিনে। ইনস্টল করুন, ফুটেজ টেনে আনুন, কাটুন। ক্যাপশন, ভয়েস আর কাটআউটের AI মডেলগুলো সেটিংস থেকে একবার ডাউনলোড করলেই পরে অফলাইনে কাজ করে। আপনার ফুটেজ কখনো আপনার ডিস্ক ছেড়ে যায় না।

**যেসবের জন্য ভালো:** TikTok, Reels ও Shorts, YouTube ভিডিও, টিউটোরিয়াল ও স্ক্রিন রেকর্ডিং, পডকাস্ট ক্লিপ, মিম।

**মেশিনের জন্যও:** একটি JSON-RPC API, যাতে স্ক্রিপ্ট আর AI এজেন্টও এটি দিয়ে ভিডিও কাটতে পারে।

## মূল বৈশিষ্ট্য

- 🚫 **কোনো ওয়াটারমার্ক নেই। অ্যাকাউন্ট নেই। পেওয়াল নেই।** কখনোই না।
- 🔒 **১০০% লোকাল।** কিছুই আপলোড হয় না, এআইও না। অফলাইনে চলে।
- 💬 **অটো-ক্যাপশন।** আপনার বলা ভাষায়, আপনার নিজের মেশিনেই তৈরি, স্টাইল করা অবস্থায় সরাসরি টাইমলাইনে।
- 🎤 **কণ্ঠ আলাদা করা।** কোনো কণ্ঠকে তার গান বা শব্দ থেকে আলাদা করে নিন, কিংবা কণ্ঠটাই সরিয়ে দিন, প্রতিটি অংশ নিজের লেভেলে।
- 🗣️ **টেক্সট-টু-স্পিচ + ভয়েস ক্লোনিং।** একটি বিনামূল্যের লোকাল কণ্ঠ, অথবা কয়েক সেকেন্ডের রেকর্ডিং থেকে যেকোনো কণ্ঠ। ডেস্কটপে।
- 🧍 **ব্যাকগ্রাউন্ড রিমুভ, ক্রোমা কি ও মাস্ক।** মানুষ আর বস্তু আপনার জন্য কেটে আলাদা হয়, গ্রিন স্ক্রিন নিজে থেকেই কি হয়ে যায়, আর প্রতিটি ক্লিপে মাস্কের স্তূপ, প্রতিটির নিজস্ব মোড ও কীফ্রেম।
- 🌀 **প্রবেশ, প্রস্থান ও লুপ অ্যানিমেশন।** ক্লিপ, ছবি, টাইটেল ও শেপের জন্য। বেছে নেওয়ার আগে প্রতিটি নিজের কার্ডে চলে দেখা যায়।
- ✨ **১০০+ ইফেক্ট, ফিল্টার ও ট্রানজিশন, ২৫টি সাউন্ড ইফেক্ট।** সিনেমাটিক লুক, ঝাঁকুনি ও ধাক্কা, রেট্রো, ওয়াইপ, সবই প্রিভিউতে লাইভ। ট্রানজিশন একটি ক্লিপ, যা আপনি অন্য যেকোনো ক্লিপের মতো সরান ও ট্রিম করেন।
- 🎞️ **কীফ্রেম।** পজিশন, স্কেল, সাইজ, রোটেশন, অপাসিটি, ভলিউম, ইফেক্টের প্যারামিটার। কার্ভ এডিটর ভেতরেই আছে।
- 🏃 **স্পিড র‍্যাম্প ও কার্ভ।** স্থির বা আঁকা, মসৃণ বা সোজা। ফ্রিজ ফ্রেম ও রিভার্স।
- 🪄 **এনহ্যান্স ও স্থির করা।** ঝাপসা বা পুরোনো ফুটেজ ফিরিয়ে আনুন, 2K পর্যন্ত। কাঁপা শটকে স্থির করুন।
- ✂️ **দ্রুত কাটুন, নিখুঁত কাটুন।** স্প্লিট, ট্রিম, রিপল, মার্জ, যুক্ত ক্যাপশন ও ওভারলে, চাইলে ম্যাগনেটিক টাইমলাইন। প্রতিটি কাট ঠিক ফ্রেমে পড়ে, প্রিভিউ ও এক্সপোর্টে একই রকম।
- 🎚️ **মাল্টি-ট্র্যাক, মাল্টি-টাইমলাইন।** ভিডিও, স্থির ছবি, টাইটেল ও শেপ যত খুশি ট্র্যাকে সাজান। এক প্রজেক্টে একাধিক কাট। ব্লেন্ড মোড, ক্রপ, ফ্লিপ।
- 📝 **টাইটেল ও শেপ।** ফন্ট, স্ট্রোক, শ্যাডো, ব্যাকগ্রাউন্ড প্লেট, রঙিন ইমোজি, আর আরবি, চীনা, হিন্দি, থাই-সহ আরও আটটি ভাষার প্রিসেট। গ্রেডিয়েন্ট, তারা, আউটলাইন ও শ্যাডোসহ শেপ।
- 🎙️ **ভয়েসওভার ও এক সুইচে কণ্ঠ পরিষ্কার।** আপনার কাটের ওপর রেকর্ড করুন। নয়েজ কমানো, কণ্ঠ উন্নত করা, লাউডনেস সমান করা। সঙ্গে চিপমাঙ্ক, রোবট, টেলিফোন ও আরও কিছু।
- 📤 **এক্সপোর্ট।** H.264, HEVC, AV1, আপনার কম্পিউটারের নিজস্ব এনকোডারে। 4K 60 পর্যন্ত, 10-বিট রঙ।
- ⚡ **দ্রুত।** প্রক্সি ভেতরেই আছে, তাই 4K মসৃণভাবে স্ক্রাব হয়। টাইটেল সব কোরে আঁকা হয়, আর উইন্ডো খোলার মুহূর্তেই প্রতিটি ইফেক্ট তৈরি থাকে।
- 🛟 **যেকোনো মেশিনে চলতে থাকে।** গ্রাফিক্স চিপ হাল ছেড়ে দিলেও প্রিভিউ আঁকা চালিয়ে যায়।
- 🤖 **স্ক্রিপ্টযোগ্য।** একটি JSON-RPC API, যা দিয়ে স্ক্রিপ্ট আর AI এজেন্ট ভিডিও কাটতে পারে। সোর্স থেকে বিল্ড করলে সঙ্গে একটি কমান্ড-লাইন টুলও পাওয়া যায়।
- 🖥️ **macOS, Windows, Linux, Android।** ২৭টি ভাষা। একই অ্যাপ, একই প্রজেক্ট ফাইল।

## ডাউনলোড

দুইভাবে পাওয়া যায়:

1. **[ওয়েবসাইট](https://concatapp.com/)** আপনার মেশিনের জন্য ঠিক বিল্ডটি দিয়ে দেয়। এখান থেকেই শুরু করুন।
2. **[GitHub Releases](https://github.com/jub0t/Concat/releases)** প্রতিটি প্ল্যাটফর্মের সব বিল্ড রাখে, ইনস্টলার, প্যাকেজ আর চেকসামসহ। যখন নিজে বেছে নিতে চান, তখনকার জন্য।

Concat এখন **বেটা** পর্যায়ে: কাজ করে, তবে এখনো কিছু খুঁত আছে। কোনোটা পেলে [জানান](https://github.com/jub0t/Concat/issues)।

**প্ল্যাটফর্ম**

- ✅ **Windows** · x86_64 (ARM বিল্ড আপাতত বন্ধ আছে, দেখুন [#326](https://github.com/jub0t/Concat/issues/326))। একটি সেটআপ ও একটি `.msi`। SmartScreen কোনো আনসাইনড বিল্ড আটকে দিলে: **More info** › **Run anyway**
- ✅ **macOS** · Intel ও Apple silicon। macOS কোনো আনসাইনড বিল্ড খুলতে না দিলে: `xattr -dr com.apple.quarantine /Applications/Concat.app`
- ✅ **Linux** · x86_64 ও ARM। `.deb`, `.rpm`, `.AppImage` এবং একটি Arch প্যাকেজ। এ ছাড়া **[Flatpark](https://flatpark.org/apps/app.concat.editor/)**-এ একটি Flatpak-ও আছে, যা একটি কমিউনিটি Flatpak রিমোট; এটি প্রতিটি রিলিজের x86_64 `.deb` মুড়ে দেয় এবং রিলিজের সঙ্গে সঙ্গে আপডেট হয়
- ✅ **Android** · ফোন ও ট্যাবলেট

✅ সমর্থিত · 🚧 কাজ চলছে · 🧪 পরীক্ষা বাকি

**সিস্টেমের প্রয়োজনীয়তা** এবং ঐচ্ছিক মডেলগুলোর সাইজ [ওয়েবসাইটে](https://concatapp.com/guides/system-requirements) দেওয়া আছে।

**[Code signing policy](../CODE_SIGNING.md)**

## কীভাবে অবদান রাখবেন

> [!IMPORTANT]
> অবদান রাখার সবচেয়ে ভালো উপায় হলো [Releases](https://github.com/jub0t/Concat/releases) পেজ থেকে একটি বিল্ড নিয়ে ব্যবহার করা: কোথায় ভেঙে পড়ে খুঁজে বের করুন, আর কোথায় আরও ভালো হতে পারে বলুন।
>
> কোড লিখতে প্রস্তুত? [CONTRIBUTING.md](../CONTRIBUTING.md)-এ সেটআপ, সোর্স ট্রির গঠন, কোন চেকগুলো চালাতে হবে, আর অবদানগুলো কোন লাইসেন্সে যায় তা লেখা আছে। স্ক্রিপ্ট, সার্ভিস বা এজেন্ট থেকে Concat চালাতে চান? [ডেভেলপার ডকস](https://concatapp.com/docs)-এ Concat API আর তার ট্রান্সপোর্টের কথা আছে: JSON-RPC। [এই Discussion](https://github.com/jub0t/Concat/discussions/3)-এ প্রজেক্টটির ঘোষণা দেওয়া হয়েছিল।
> 
> অবদানকারীরা Discord সার্ভারে `@Contributor` রোল নিতে পারেন: শুধু চেয়ে নিন।

## স্টারের ইতিহাস

<a href="https://www.star-history.com/?repos=jub0t%2Fconcat&type=date&releases=&legend=bottom-right">
 <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=jub0t/concat&type=date&legend=bottom-right" />
</a>

## অবদানকারী

<a href="https://github.com/jub0t/Concat/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=jub0t/concat">
</a>

## DMCA

আপনি যদি মনে করেন যে এই রিপোজিটরি, এর রিলিজ, অথবা এর বিতরণ করা কোনো প্যাকেজ বা মডেলের কিছু আপনার কপিরাইট লঙ্ঘন করছে, তাহলে [jub0trd@gmail.com](mailto:jub0trd@gmail.com)-এ ইমেইল করুন এবং তাতে দিন: আপনার মালিকানাধীন কাজটির বিবরণ, লঙ্ঘনকারী উপাদান এখানে যেখানে আছে তার লিংক, আপনার যোগাযোগের তথ্য, এই মর্মে একটি বিবৃতি যে আপনি সরল বিশ্বাসে মনে করেন এই ব্যবহার আপনি, আপনার প্রতিনিধি বা আইন অনুমোদন করেনি, এবং মিথ্যা সাক্ষ্যের শাস্তির শর্তে এই মর্মে একটি বিবৃতি যে নোটিশটি সঠিক এবং আপনিই মালিক বা মালিকের পক্ষে কাজ করার জন্য অনুমোদিত, যাতে আপনার হাতে করা বা ইলেকট্রনিক স্বাক্ষর থাকবে। বৈধ নোটিশের ওপর দ্রুত ব্যবস্থা নেওয়া হয়, এবং যার উপাদান সরানো হয়েছে তিনি একই ঠিকানায় পাল্টা নোটিশ (counter-notice) পাঠাতে পারেন।
