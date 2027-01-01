[![sshift — See your input before the round trip.](showcase/banner.svg)](https://justn-hyeok.github.io/sshift/tour/)

# sshift

**로컬 입력 미리보기와 원격 응답의 차이를 체험하세요.** · [인터랙티브 데모](https://justn-hyeok.github.io/sshift/tour/)

[English](README.md) · [벤치마크](BENCHMARKS.md) · [설치와 문제 해결](rust/README.md) · [v0.2.8](https://github.com/justn-hyeok/sshift/releases/tag/v0.2.8)

[![Linux PTY 영문 입력 중앙값](https://justn-hyeok.github.io/sshift/badge.svg)](https://justn-hyeok.github.io/sshift/) · [벤치마크 실행](https://github.com/justn-hyeok/sshift/actions/workflows/benchmarks.yml)

SSH로 Codex, Claude Code, agy를 사용할 때 원격 응답을 기다리는 동안 입력을 로컬에서 먼저 보여준다. 입력은 원격 앱에 그대로 전달되고, 원격 화면이 도착하면 미리보기를 교체한다.

| 동작 | 먼저 보이는 것 (로컬 미리보기) | 원격 확인이 필요한 것 |
|---|---|---|
| 타이핑 | 확인된 입력란에 입력한 글자 | 자동 완성, 명령 실행, 에이전트 답변, 원격 에코 |
| 왼쪽 클릭 | 누른 위치의 짧은 강조 표시 | 버튼 동작과 화면 전환 |
| 스크롤 | 이미 본 내용을 한 줄씩 복원한 화면 | 아직 받지 않은 줄 |

[출시 전 벤치마크](BENCHMARKS.md)에서 한글 한 글자의 미리보기 중앙값은 **0.147ms**, 원격 확인 중앙값은 **373.233ms**였다.

[한중일 확정 문자 비교](BENCHMARKS.md#cjk-benchmarks) · v0.2.4 Rust 버전은 한글과 일본어 가나, 한자, 일부 문장부호를 로컬에 먼저 표시한다.

**미리보기는 기본으로 꺼져 있다.** 비밀번호나 토큰을 입력하기 전에 허용을 취소한다. 화면만으로 숨김 입력을 항상 감지할 수는 없다.

## Apple Silicon Mac 권장 설치 방법 · Homebrew

```sh
brew install justn-hyeok/tap/sshift
sshift --version
```

업데이트는 `brew update && brew upgrade sshift`로 한다. 수동 설치한 버전이 계속 실행되면 `type -a sshift`로 경로를 확인한다. 기존 플러그인은 전환 전에 백업한다.

Herdr를 쓴다면 포함된 플러그인을 한 번만 연결한다. 기존 플러그인이 있으면 덮어쓰지 않는다.

```sh
mods="${HERDR_APP_HOME:-$HOME/.config/herdr-app}/mods"
mkdir -p "$mods" && ln -s "$(brew --prefix sshift)/libexec/sshift" "$mods/"
```

아래 Herdr 안내의 ZIP 설치 단계는 건너뛴다. 삭제할 때는 직접 만든 플러그인 심볼릭 링크만 해제한 뒤 `brew uninstall sshift`를 실행한다.

## 소스로 네이티브 CLI 설치

Linux x86_64와 ARM64용 압축 파일은 [수동 다운로드](#수동-다운로드)에 있다. 소스로 설치하려면 입력하는 기기에 OpenSSH와 최신 안정 Rust를 준비한 뒤 저장소 루트에서 실행한다.

```sh
./rust/install.sh
./rust/install.sh --check
~/.local/bin/sshift --doctor
```

Linux에는 CLI만, Apple Silicon에는 Herdr 모드도 설치된다. 새 소스의 `./rust/install.sh --upgrade`로 업데이트하고 `--uninstall`로 설정을 남긴 채 설치 파일을 제거한다. 설치 기록이 없는 기존 버전은 수동 백업이 필요하다.

`sshift --doctor`로 실행 파일 중복과 Herdr 버전 차이를 확인할 수 있다. 호스트별 기본값은 SSH 설정의 `Host` 항목에 두고 미리보기는 세션마다 `--predict`로 켠다. `sshift --completions bash`에서 마지막 인자로 `bash`, `zsh`, `fish` 중 하나를 골라 자동완성 스크립트를 출력한다. [플랫폼별 설치 안내](rust/README.md#native-cli-installation)

## 수동 다운로드

| 사용 환경 | 다운로드 | 설치 항목 |
|---|---|---|
| Apple Silicon Mac에서 Herdr 사용 | [플러그인 ZIP](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-herdr-macos-arm64.zip) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-herdr-macos-arm64.zip.sha256) | 실행 파일을 포함한 플러그인 |
| Apple Silicon Mac에서 터미널 사용 | [CLI 압축 파일](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-macos-arm64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-macos-arm64.tar.gz.sha256) | `sshift` 명령과 이 명령을 사용하는 플러그인 |
| Linux에서 터미널 사용 (x86_64) | [CLI 압축 파일](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-x86_64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-x86_64.tar.gz.sha256) | `sshift` 명령만 |
| Linux에서 터미널 사용 (ARM64) | [CLI 압축 파일](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-arm64.tar.gz) · [SHA-256](https://github.com/justn-hyeok/sshift/releases/download/v0.2.8/sshift-0.2.8-linux-arm64.tar.gz.sha256) | `sshift` 명령만 |
| Linux 또는 macOS에서 Python 사용 | [Python 설치 안내](README.md#python-prototype-for-linux) | 독립 실행형 타이핑 미리보기 |

Mac 패키지 두 개는 같은 플러그인 폴더를 사용한다. Rust와 Python은 명령 이름이 같다. 한 환경에는 한 가지 방법으로만 설치한다.

## Herdr에서 시작하기

로컬 Mac에만 sshift를 설치한다. 원격에는 Herdr Core와 사용할 에이전트가 필요하다. 예시의 `devbox`는 본인의 SSH 별칭으로 바꾼다.

1. `ssh -oBatchMode=yes devbox true`가 암호 입력 없이 성공하는지 확인한다.
2. ZIP과 체크섬을 같은 폴더에 저장한다. 그 폴더에서 `shasum -a 256 -c sshift-0.2.8-herdr-macos-arm64.zip.sha256`을 실행해 `OK`를 확인한다.
3. 압축을 풀고 **sshift/Install.command**를 더블클릭한다. macOS가 공증되지 않은 파일을 차단할 수 있다.
4. Herdr 명령 팔레트에서 **sshift · 입력 예측 설정**을 연다. `devbox`를 입력하고 **머신 추가**를 누른다.
5. 새 머신 **sshift-devbox**에서 에이전트를 실행한다. 셸에서 시작했다면 탭을 다시 연결한다. 기존 머신의 탭은 원래 연결을 유지한다.
6. 설정에서 사용할 탭을 찾아 **15분 허용** 또는 **닫을 때까지 허용**을 선택한다. 에이전트가 입력란을 다시 그리면 미리보기가 시작된다.

**15분 허용**은 같은 로컬 중계에서 해당 원격 터미널을 보는 다른 연결에도 적용된다. **닫을 때까지 허용**은 현재 연결에만 적용되며 탭 연결을 끊거나 중계를 재시작하면 해제된다. 기간을 바꾸려면 **허용 취소**를 먼저 누른다.

속도 로그는 미리보기와 별개로 자동 기록된다. 입력과 화면 내용은 저장하지 않지만 활동 시각과 전송량은 남는다. **속도 로그 끄기**를 눌러도 기존 파일은 남는다. [로그 위치와 읽는 법](rust/README.md#speed-logs)

## 터미널에서 시작하기

수동 설치를 선택했다면 CLI 압축 파일과 체크섬을 받은 폴더에서 실행한다.

```sh
shasum -a 256 -c sshift-0.2.8-macos-arm64.tar.gz.sha256 &&
  tar xzf sshift-0.2.8-macos-arm64.tar.gz &&
  cd sshift-0.2.8-macos-arm64 &&
  ./install.sh &&
  ~/.local/bin/sshift --version
```


`~/.local/bin`을 `PATH`에 추가한다. 원격에서 SSH로 에이전트를 실행할 수 있어야 한다. 독립 실행에는 Herdr가 필요 없다.

```sh
sshift --predict devbox -- codex
sshift --predict --lang ko devbox -- claude
sshift --no-predict devbox -- agy
```

운영체제에서 조합과 후보 선택을 마친 글자부터 미리 보여준다. 일본어와 중국어는 기본 언어 설정인 `auto`로 사용한다. Herdr도 이 설정을 쓴다. `が`는 바로 표시하고, `か`와 탁점(U+3099)을 한꺼번에 보내면 원격 응답을 기다린다.

**Rust v0.2.4** · 기본 언어 설정 `auto`에서 프랑스어·독일어·스페인어·포르투갈어·러시아어·우크라이나어·그리스어·베트남어·태국어도 [미리 볼 수 있다](BENCHMARKS.md#multilingual-input).

줄이 바뀌어도 `กิ้`의 모음과 성조는 자음과 함께 표시한다. 결합 부호가 단독으로 오거나 한 글자에 네 개 이상 붙으면 원격 표시를 기다린다. 원격 편집기가 한 번에 부호 하나만 지우면 다음 응답에서 미리보기를 바로잡는다.

매번 새 CLI 프로세스를 시작하며 연결이 끊기면 자동으로 재접속하지 않는다.

## 오프라인 진단과 세션 통계 (Rust v0.2.7)

위에서 설치한 독립 실행 CLI로 확인한다.

```sh
sshift --doctor
sshift --predict --stats devbox -- codex
```

`--doctor`는 네트워크 연결 없이 터미널 상태를 표시하고 Codex, Claude Code, agy의 모의 입력창에서 한글 표시와 암호 입력 차단을 검사한다. 모의 검사 실패 시 종료 코드는 1이다. 터미널 연결 여부는 참고용이다. `sshift doctor`는 기존대로 doctor라는 SSH 호스트에 접속한다.

민감한 정보가 없는 세션에서만 `--stats`를 사용한다. 독립 실행 세션이 끝나면 입력 원문이나 화면 내용 없이 표준 오류에 한 줄로 출력한다.

- `confirmed_edits`는 원격 화면과 일치한 편집 수다.
- `unmatched_edits`는 원격 화면과 대조하지 못해 버린 편집 수다.
- `expired_overlays`는 미리보기가 시간 초과로 사라진 횟수다. 이후 원격 화면과 일치할 수 있다.

편집은 백스페이스를 포함해 유니코드 스칼라 단위로 센다. 제출·취소·민감 입력 전환 등으로 집계에서 빠진 편집이 있을 수 있다. 이 값만으로 화면 예측 정확도나 네트워크 왕복 시간을 계산할 수 없다.

## 업데이트와 삭제

- ZIP으로 설치했다면 사용 중인 연결을 종료한 뒤 새 ZIP의 `sshift` 폴더에서 `./Install.command --upgrade`를 실행한다. 이전 설치는 Herdr 설정 폴더의 `sshift.bak`에 보관한다. 기존 백업이 있으면 중단한다.
- CLI 설치본은 ZIP 업그레이드 대상에서 제외된다. [설치별 교체와 복구 방법](rust/README.md#update-or-restore-the-plugin)을 확인한다.
- 삭제하려면 먼저 sshift로 추가한 머신의 연결을 닫고 해당 머신만 제거한다. [설치 파일 삭제 방법](rust/README.md#remove)
