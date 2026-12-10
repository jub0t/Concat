<p align="center">
  <img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/concat-mark-dark.png" alt="Concat" width="100" />
</p>

<h1 align="center">Concat</h1>
<h3 align="center">무료 오픈 소스 크로스 플랫폼 비디오 편집기.</h3>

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

[🇬🇧 English](../README.md) · [🇩🇪 Deutsch](README.de.md) · [🇪🇸 Español](README.es.md) · [🇫🇷 Français](README.fr.md) · [🇮🇹 Italiano](README.it.md) · [🇳🇱 Nederlands](README.nl.md) · [🇵🇱 Polski](README.pl.md) · [🇧🇷 Português (Brasil)](README.pt-BR.md) · [🇷🇺 Русский](README.ru.md) · [🇺🇦 Українська](README.uk.md) · [🇹🇷 Türkçe](README.tr.md) · [🇦🇿 Azərbaycanca](README.az.md) · [🇭🇷 Hrvatski](README.hr.md) · [🇭🇺 Magyar](README.hu.md) · [🇮🇩 Bahasa Indonesia](README.id.md) · [🇻🇳 Tiếng Việt](README.vi.md) · [🇹🇭 ไทย](README.th.md) · [🇯🇵 日本語](README.ja.md) · **🇰🇷 한국어** · [🇨🇳 简体中文](README.zh-Hans.md) · [🇹🇼 繁體中文](README.zh-TW.md) · [🇸🇦 العربية](README.ar.md) · [🇮🇱 עברית](README.he.md) · [🇮🇷 فارسی](README.fa.md) · [🇮🇳 हिन्दी](README.hi.md) · [🇵🇰 اردو](README.ur.md) · [🇧🇩 বাংলা](README.bn.md)

> 2026년 10월 11일 기준 영어 README를 번역한 것입니다. 최신 내용은 영어판이 유지합니다.

## 유료 스폰서

<table width="100%">
  <tr>
    <td align="center">
      <a href="https://proxyon.io/?ref=RyT0teOs"><img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/proxyon_sponsor_logo.png" alt="Proxyon" width="80" /></a><br />
      <a href="https://proxyon.io/?ref=RyT0teOs"><b>Proxyon</b></a><br />
      <sub>개발자를 위한 종량제 프록시<br />코드 <code>JUB0T</code>로 20 % 할인</sub>
    </td>
  </tr>
</table>

</div>

> [!IMPORTANT]
> **Concat의 공식 웹사이트는 [concatapp.com](https://concatapp.com/)입니다.** 공식 빌드는 그곳과 [GitHub Releases](https://github.com/jub0t/Concat/releases)에서만 받을 수 있습니다. Concat은 무료이고 광고가 없으므로, 돈을 받거나 광고를 보여 주는 사본은 저희 것이 아닙니다.

## 소개

Concat은 macOS, Windows, Linux, Android용 무료 오픈 소스 비디오 편집기입니다. 대부분의 편집에 필요한 것을 모두 다룹니다: 자동 자막, 음성 분리, 텍스트 음성 변환, 배경 제거, 애니메이션과 키프레임, 효과와 타이틀, 멀티트랙 편집, 4K 내보내기. 단, 함정은 없습니다: 워터마크 없음, 계정 없음, 구독 없음, 업로드 없음.

모든 것이 GPU 컴포지터를 갖춘 네이티브 Rust 엔진 위에서 로컬로 실행됩니다. 설치하고, 영상을 끌어다 놓고, 자르면 됩니다. 자막, 음성, 배경 제거용 AI 모델은 설정에서 한 번만 내려받으면 그 뒤로는 오프라인으로 동작합니다. 당신의 영상은 디스크 밖으로 나가지 않습니다.

**이런 데 좋습니다:** TikTok, Reels, Shorts, YouTube 영상, 튜토리얼과 화면 녹화, 팟캐스트 클립, 밈.

**기계를 위해서도:** JSON-RPC API가 있어 스크립트와 AI 에이전트도 이것으로 영상을 편집할 수 있습니다.

## 주요 기능

- 🚫 **워터마크 없음. 계정 없음. 유료 장벽 없음.** 영원히.
- 🔒 **100 % 로컬.** 아무것도 업로드하지 않습니다. AI도 마찬가지입니다. 오프라인에서 동작.
- 💬 **자동 자막.** 말하는 언어 그대로, 내 컴퓨터에서 만들어지고, 스타일이 적용된 채 바로 타임라인에 들어갑니다.
- 🎤 **음성 분리.** 음악이나 소음에서 목소리를 뽑아내거나 목소리만 제거하고, 각 부분을 따로 음량 조절할 수 있습니다.
- 🗣️ **텍스트 음성 변환 + 음성 복제.** 무료 로컬 음성, 또는 몇 초 분량의 녹음으로 만든 원하는 목소리. 데스크톱에서 사용할 수 있습니다.
- 🧍 **배경 제거, 크로마 키, 마스크.** 사람과 사물을 알아서 오려 내고, 그린 스크린은 스스로 키잉하며, 모든 클립에 마스크를 쌓을 수 있고 마스크마다 고유한 모드와 키프레임이 있습니다.
- 🌀 **인, 아웃, 반복 애니메이션.** 클립, 사진, 타이틀, 도형에 사용합니다. 고르기 전에 각 카드에서 바로 재생됩니다.
- ✨ **100개 이상의 효과, 필터, 전환과 25가지 사운드 효과.** 시네마틱 룩, 흔들림과 충격, 레트로, 와이프까지 모두 미리보기에서 실시간으로 확인합니다. 전환은 다른 클립처럼 옮기고 다듬는 클립입니다.
- 🎞️ **키프레임.** 위치, 배율, 크기, 회전, 불투명도, 볼륨, 효과 매개변수. 곡선 편집기 내장.
- 🏃 **속도 램프와 곡선.** 일정하게 또는 직접 그려서, 부드럽게 또는 직선으로. 프리즈 프레임과 역재생.
- 🪄 **향상과 흔들림 보정.** 흐릿하거나 오래된 영상을 최대 2K까지 복원합니다. 흔들린 샷은 안정시킵니다.
- ✂️ **빠르게, 정확하게 자르기.** 분할, 트림, 리플, 병합, 연결된 자막과 오버레이, 원한다면 마그네틱 타임라인. 모든 컷이 프레임에 정확히 떨어지며 미리보기와 내보내기가 같습니다.
- 🎚️ **멀티트랙, 멀티 타임라인.** 영상, 정지 이미지, 타이틀, 도형을 원하는 만큼 많은 트랙에 쌓으세요. 한 프로젝트에 여러 편집본. 블렌드 모드, 자르기, 뒤집기.
- 📝 **타이틀과 도형.** 글꼴, 외곽선, 그림자, 배경 판, 컬러 이모지, 아랍어, 중국어, 힌디어, 태국어에 그 밖의 8개 언어까지 더한 프리셋. 그러데이션, 별, 윤곽선, 그림자를 쓰는 도형.
- 🎙️ **내레이션과 스위치 하나로 끝내는 음성 정리.** 편집 위에 바로 녹음하세요. 노이즈 제거, 음성 향상, 음량 평준화. 다람쥐, 로봇, 전화 목소리 같은 효과도 있습니다.
- 📤 **내보내기.** H.264, HEVC, AV1, 컴퓨터 자체 인코더로. 최대 4K 60, 10비트 색상.
- ⚡ **빠름.** 프록시가 내장되어 4K도 부드럽게 스크럽됩니다. 타이틀은 모든 코어에서 그려지고, 창이 열리는 순간 모든 효과가 준비되어 있습니다.
- 🛟 **어떤 컴퓨터에서도 계속 작동.** 그래픽 칩이 포기해도 미리보기는 계속 그려집니다.
- 🤖 **스크립트 가능.** 스크립트와 AI 에이전트가 영상을 편집할 수 있는 JSON-RPC API. 소스에서 빌드하면 명령줄 도구가 추가됩니다.
- 🖥️ **macOS, Windows, Linux, Android.** 27개 언어. 같은 앱, 같은 프로젝트 파일.

## 다운로드

두 가지 길:

1. **[웹사이트](https://concatapp.com/)** 가 당신의 기기에 맞는 빌드를 건네줍니다. 여기서 시작하세요.
2. **[GitHub Releases](https://github.com/jub0t/Concat/releases)** 에는 모든 플랫폼의 모든 빌드가 설치 프로그램, 패키지, 체크섬과 함께 있습니다. 직접 고르고 싶을 때.

Concat은 **베타**입니다: 동작하지만 아직 거친 부분이 있습니다. 발견하면 [알려주세요](https://github.com/jub0t/Concat/issues).

**플랫폼**

- ✅ **Windows** · x86_64 (ARM 빌드는 일시 중단됨, [#326](https://github.com/jub0t/Concat/issues/326) 참고). 설치 프로그램과 `.msi`. SmartScreen이 서명되지 않은 빌드를 막으면: **추가 정보** › **실행**
- ✅ **macOS** · Intel과 Apple Silicon. macOS가 서명되지 않은 빌드를 열지 않으면: `xattr -dr com.apple.quarantine /Applications/Concat.app`
- ✅ **Linux** · x86_64와 ARM. `.deb`, `.rpm`, `.AppImage`, Arch 패키지. 그리고 **[Flatpark](https://flatpark.org/apps/app.concat.editor/)**의 Flatpak도 있습니다. 각 릴리스의 x86_64 `.deb`를 감싸고 릴리스와 함께 업데이트되는 커뮤니티 Flatpak 원격 저장소입니다
- ✅ **Android** · 휴대폰과 태블릿

✅ 지원 · 🚧 작업 중 · 🧪 테스트 예정

**시스템 요구 사항**과 선택 모델의 크기는 [웹사이트](https://concatapp.com/guides/system-requirements)에 있습니다.

**[Code signing policy](../CODE_SIGNING.md)**

## 기여하는 법

> [!IMPORTANT]
> 가장 좋은 기여는 [Releases](https://github.com/jub0t/Concat/releases) 페이지에서 빌드를 받아 써 보는 것입니다: 어디서 깨지는지 찾고, 어디가 더 나아질 수 있는지 말해 주세요.
>
> 코드를 쓸 준비가 되셨나요? [CONTRIBUTING.md](../CONTRIBUTING.md)에 설정, 트리 구조, 실행할 검사, 기여의 라이선스가 적혀 있습니다. 스크립트, 서비스, 에이전트에서 Concat을 다루시나요? [개발자 문서](https://concatapp.com/docs)에 Concat API와 전송 방식(JSON-RPC)이 있습니다. 프로젝트는 [이 Discussion](https://github.com/jub0t/Concat/discussions/3)에서 공개되었습니다.
> 
> 기여자는 Discord 서버에서 `@Contributor` 역할을 받을 수 있습니다. 요청만 하세요.

## 스타 추이

<a href="https://www.star-history.com/?repos=jub0t%2Fconcat&type=date&releases=&legend=bottom-right">
 <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=jub0t/concat&type=date&legend=bottom-right" />
</a>

## 기여자

<a href="https://github.com/jub0t/Concat/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=jub0t/concat">
</a>

## DMCA

이 저장소나 그 릴리스, 또는 이 저장소가 배포하는 패키지나 모델에 있는 무언가가 귀하의 저작권을 침해한다고 생각되면 [jub0trd@gmail.com](mailto:jub0trd@gmail.com)로 다음 내용을 담아 이메일을 보내 주세요: 귀하가 소유한 저작물에 대한 설명, 침해 자료가 이곳에 나타나는 위치의 링크, 귀하의 연락처, 해당 사용이 귀하나 귀하의 대리인 또는 법률에 의해 허락되지 않았다고 선의로 믿는다는 진술, 그리고 위증 시 처벌을 감수하고 통지 내용이 정확하며 귀하가 권리자이거나 권리자를 대리할 권한이 있다는 진술(귀하의 자필 서명 또는 전자 서명 포함). 유효한 통지는 신속하게 처리되며, 자료가 삭제된 사람은 누구나 같은 주소로 반론 통지(counter-notice)를 보낼 수 있습니다.
