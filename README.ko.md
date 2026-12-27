# gemini-web-mcp

[English](README.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | **한국어**

**Rust + 순수 SVG 벡터 콘솔 + 내장 Edge WebView2 브라우저**로 제작된 Gemini 웹용 MCP 브리지입니다. AI 에이전트가 분할한 하위 작업을 **Gemini 웹 작업 모드**(`https://gemini.google.com/app`)로 병렬 전달하며, 사람과 유사한 입력 리듬, 에이전트 제어 컨텍스트 유지 및 크래시 방지용 원격 대화 정리, 첨부 파일 전송, Google Drive 결과물 수집을 지원합니다.

> **플랫폼 및 유의사항**: 내장 WebView2는 현재 **Windows 10/11 (x64)** 환경에서 동작합니다. 실제 내장 브라우저와 사람 같은 타이핑 리듬으로 자동화 흔적을 줄일 수 있지만, 서드파티 계정 정책에 따른 무위험을 보장할 수는 없습니다. 로그인·2단계 인증·CAPTCHA는 항상 사용자가 직접 완료합니다.

## 주요 기능

1. **Gemini 웹 작업 모드, 모델 선택 & 고속 붙여넣기 입력**
   - `typing.rs`: 기본 `paste`(베지어 이동 + `ClipboardEvent('paste')` 전송, 약 1초)를 사용하며, 선택적 `natural` / `fast` / `careful` 입력 리듬(IME 청크, 오타 교정)도 그대로 지원합니다.
   - `humanizer.rs`: 코드 블록, 인라인 코드, URL을 원형 그대로 유지하는 `none` / `light` / `natural` 모드.
   - 상위 티어 `model` 라우팅(기본 `auto_high`: 프론트엔드/UI/SVG는 `neon` → `Neon High`/`氖 高`, 백엔드/Rust/시스템은 `helium` → `Helium High`/`氦 高`, 일반 작업은 `highest`, `auto`는 현재 모델 유지)과 `task`(`对话 | 任务` 토글, 사이드바 `/agent`와 분리), `agent`, `deep_research`, `canvas`, `thinking`, `pro`, `flash`, `fast`, `default` 이중언어 자동 전환을 지원합니다.
   - **Gemini Web 스킬(`@skill_name`) 및 커스텀 Web MCP**: `skills: [...]` 비파괴 멘션 호출, `gemini_list_skills` / `gemini_create_skill`(`?skillEditor` 또는 업로드) / `gemini_delete_skill`, 커스텀 HTTPS MCP 앱 관리(`gemini_list_web_mcps` / `gemini_add_web_mcp` / `gemini_remove_web_mcp`, 비밀값 로그/반환 금지), `gemini_probe_dom(url=...)`을 지원합니다.
   - 출력 수집은 정상 가시 DOM(코드 펜스 복원)과 정식 Google Drive 내보내기만 사용합니다.
2. **병렬 DAG 스케줄링 & 크래시 방지 정리**
   - `depends_on` 의존성 순서 제어(순환 감지·상위 출력 주입) 및 동시 실행 슬롯 제한(기본 `6`, 범위 `1–12`, 시작 지터 적용).
   - **원격 삭제 전 영구 저장**: 결과물을 로컬에 저장하고 SHA-256 검증을 마친 뒤에만 원격 대화를 삭제합니다.
   - **대화별 유지 정책은 에이전트가 결정**: `keep_context: false`(기본)는 수집 직후 원격 대화를 삭제해 브라우저 부하를 줄이고, `keep_context: true`는 실시간 `gemini_url`을 유지해 `gemini_send_followup`으로 후속 질문을 이어갈 수 있습니다. `gemini_set_context_policy` / `gemini_delete_conversation`으로 언제든 전환 가능합니다.
3. **내장 Edge WebView2 브라우저(기본 헤드리스 데몬)**
   - Playwright, Selenium, `--enable-automation`, 헤드리스 Chrome 미사용.
   - 공유 영구 WebView2 프로필로 Google 로그인, 2FA/CAPTCHA 해결, 각 대화 링크 확인 지원.
   - 에이전트는 GUI를 열지 않고 백그라운드 `daemon`을 통해 작업하며, 벡터 콘솔(`gui` / `cli show`)은 필요할 때만 열고 `X`를 누르면 백그라운드로 숨겨집니다.
4. **순수 SVG 벡터 콘솔 GUI**
   - 외부 CDN/비트맵 없이 인터랙티브 DAG, 동시성/수집 링 게이지, 타이핑 간격 파형 및 베지어 궤적 그래프, 대화 풀 카드, 자연화 미리보기, Google Drive 수집 패널, 설정 및 MCP 스니펫을 제공합니다.
5. **첨부 파일, Google Drive 수집 & 경량 API**
   - 로컬 파일(`--attach`), 이미지(`--image`), WebView2로 가져온 Drive 파일(`--drive-file`), Drive 링크(`--drive-link`) 전송 지원. `ClipboardEvent('paste')`를 우선 시도하고 실패 시 `DragEvent('drop')` → `<input type="file">`로 자동 폴백합니다.
   - Gemini 응답 어디에 있든 Google Drive / Docs 링크(일반 URL, 공백 없는 한중일 문장, Markdown 링크, `<a href>`, `google.com/url?q=` 리디렉션, open shadow DOM)를 추출하며, 내보낼 수 없는 폴더 링크는 건너뜁니다.
   - `drive.rs`는 로컬 `gdrive` CLI(읽기 전용 우선, `empty-trash` 미호출)를 래핑하며 전역/TUN 프록시 없이 하위 프로세스에만 `drive.proxy`를 주입할 수 있습니다. 명시적 Drive/Docs URL·ID는 내장 WebView2 세션에서 직접 내보내기(`fetch_drive_via_webview`)도 지원합니다.
   - `gemini_health`, `gemini_list_conversations`(기본 `limit=20`) 및 주요 변경 엔드포인트는 **기본적으로 요약만** 반환하며, `wait`는 기본 **240s**(기본 상한 **300s**, 최대 **600s**)로 완료 즉시 반환하고 `progressToken` 제공 시 MCP `notifications/progress`를 전송하며 실제 `waited_secs`, `timeout_cap_secs`, `next_action`, `fallback`을 반환합니다.
   - 성능 및 메모리 최적화: 숨겨진 WebView2 탭 GPU 렌더링 중지(`put_IsVisible(false)`), 창 숨김 시 콘솔 JSON 푸시 중지, `__drive__` 임시 탭 수집 후 자동 종료, `state.json` 컴팩트 JSON 및 변경 시에만 디스크 쓰기, 적응형 폴링 간격, 턴별 아티팩트(`<conv_id>_t<N>.md`), 비-Docs `/file/d/` 네이티브 WebView2 다운로드 및 오류 페이지 차단을 적용했습니다.

## 설치 방법

### 1. 사전 요구 사항

- **Windows 10/11 (x64)**
- **Microsoft Edge WebView2 Runtime** (Windows 11 및 대부분의 Windows 10에 기본 포함)
- **Rust 툴체인(stable)**: [rustup.rs](https://rustup.rs/)에서 설치
- **Visual Studio Build Tools** (**C++를 사용한 데스크톱 개발** 워크로드 포함)
- *(선택)* 폴더 목록/태그 검색을 사용하려면 **`gdrive` CLI**를 `PATH`에 추가하거나 `drive.gdrive_bin`으로 지정

### 2. 클론 및 빌드

```powershell
git clone https://github.com/yaoming00268/gemini-web-mcp.git
cd gemini-web-mcp
cargo build --release
```

빌드된 실행 파일 위치:

```text
target\release\gemini-web-mcp.exe
```

*(선택)* Cargo `bin` 경로에 설치:

```powershell
cargo install --path . --locked
```

### 3. 테스트 및 검사 *(선택)*

```powershell
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
```

### 4. 로컬 Skill 번들 설치 *(선택)*

```powershell
.\target\release\gemini-web-mcp.exe cli install-skill
# 사용자 지정 경로 설치:
.\target\release\gemini-web-mcp.exe cli install-skill --target "$env:USERPROFILE\.gemini\config\skills\gemini-web-worker"
```

`skills/gemini-web-worker/`가 복사되고 `scripts/gwm.ps1`이 실행 파일을 자동으로 찾도록 `bin-path.txt`가 생성됩니다.

### 5. MCP 서버 등록

MCP 클라이언트 설정 파일에 아래 항목을 추가하세요(경로는 실제 환경에 맞게 수정):

```json
{
  "mcpServers": {
    "gemini-web-mcp": {
      "command": "C:\\path\\to\\gemini-web-mcp\\target\\release\\gemini-web-mcp.exe",
      "args": ["mcp"]
    }
  }
}
```

첫 도구 호출 시 숨겨진 백그라운드 daemon을 자동 실행하지 않으려면 `"args": ["mcp", "--no-autostart"]`로 설정하세요.

### 6. 최초 Google 로그인

```powershell
.\target\release\gemini-web-mcp.exe gui
```

내장 브라우저 창에서 `https://gemini.google.com/app`에 직접 로그인하세요. 창을 닫으면(`X`) 백그라운드에 숨어 계속 동작하므로 이후 MCP/CLI 호출에는 창을 다시 열 필요가 없습니다.

### 7. 선택 설정(`config.json`)

최초 실행 시 `%LOCALAPPDATA%\gemini-web-mcp\config.json`이 자동 생성됩니다(예시는 [config.example.json](config.example.json) 참고). `gdrive` 하위 프로세스에만 프록시를 주입하려면:

```json
{
  "drive": {
    "enabled": true,
    "gdrive_bin": "gdrive",
    "proxy": "http://127.0.0.1:8086",
    "default_export_format": "md"
  }
}
```

## 빠른 시작(CLI)

```powershell
# 백그라운드 daemon (MCP/CLI 호출 시 자동 시작)
.\target\release\gemini-web-mcp.exe daemon

# 필요 시 벡터 콘솔 GUI 열기 / 숨기기 / 완전 종료
.\target\release\gemini-web-mcp.exe gui
.\target\release\gemini-web-mcp.exe cli show
.\target\release\gemini-web-mcp.exe cli hide
.\target\release\gemini-web-mcp.exe cli shutdown

# 요약 상태 및 대화 목록 (--conversations / --events N / --config / --full / --details 지원)
.\target\release\gemini-web-mcp.exe cli status
.\target\release\gemini-web-mcp.exe cli list
.\target\release\gemini-web-mcp.exe cli list --details

# 자연화 및 타이핑 리듬 드라이런
.\target\release\gemini-web-mcp.exe cli preview --prompt "아키텍처 트레이드오프 정리" --humanize light --typing natural

# 파일, 이미지, Drive 파일, Drive 링크를 첨부해 작업 모드 실행
.\target\release\gemini-web-mcp.exe cli submit --mode task `
  --attach .\notes.md `
  --image .\diagram.png `
  --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" `
  --drive-link "https://drive.google.com/file/d/<FILE_ID>/view" `
  --wait --prompt "첨부 자료를 요약하고 핵심 리스크를 정리해 주세요"

# 멀티턴 대화(유지 -> 후속 질문 -> 정책 변경 -> 삭제)
.\target\release\gemini-web-mcp.exe cli submit --title "설계" --mode task --keep-context --wait --prompt "모듈 경계 초안 작성"
.\target\release\gemini-web-mcp.exe cli send <conv_id> --wait --prompt "오류 처리 전략 확장"
.\target\release\gemini-web-mcp.exe cli policy <conv_id> --keep false
.\target\release\gemini-web-mcp.exe cli delete <conv_id>

# 병렬 DAG 배치
.\target\release\gemini-web-mcp.exe cli batch --file subtasks.json --wait

# Google Drive 대용량 결과물 수집
.\target\release\gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md
.\target\release\gemini-web-mcp.exe cli drive-collect --file "https://docs.google.com/document/d/<FILE_ID>/edit" --format txt

# 탭 포커스 및 DOM 셀렉터 진단
.\target\release\gemini-web-mcp.exe cli open <conv_id>
.\target\release\gemini-web-mcp.exe cli probe
```

## MCP 도구 목록(17개)

| 도구 | 설명 |
| --- | --- |
| `gemini_health` | daemon, 로그인, 슬롯, 최신 DOM 진단, Drive 상태(기본 요약; `include_conversations`, `events_limit`, `include_config`, `full` 지원) |
| `gemini_list_modes` | 지원 모드, 자연화 단계, 타이핑 프리셋 목록 |
| `gemini_preview_humanize` | 자연화 및 타이핑 텔레메트리 드라이런 |
| `gemini_submit_subtask` | 단일 하위 작업 전송(`task_mode`, `keep_context`, `drive_output`, `attachments`, `wait`) |
| `gemini_batch_dispatch` | 병렬 DAG 배치 전송(`parent_task_id`, `subtasks[]`, `wait_all`) |
| `gemini_list_conversations` | 대화 요약 목록(`parent_task_id`, `state`, `include_details` 지원) |
| `gemini_get_conversation` | 단일 대화 상세 조회(페이지네이션·텔레메트리 지원) |
| `gemini_wait_for_conversation` | 단일 대화 또는 배치 완료 대기 |
| `gemini_send_followup` | 유지된 대화에 후속 메시지 전송 |
| `gemini_collect_result` | 로컬 수집 및 SHA-256 백업 강제 실행 |
| `gemini_set_context_policy` | `keep_context` / `auto_delete_on_collect` 전환 |
| `gemini_delete_conversation` | 원격 대화 삭제(로컬 기록 삭제 선택 가능) |
| `gemini_focus_conversation` | GUI에서 대화 탭 또는 `__login__` 포커스 |
| `gemini_probe_dom` | DOM 셀렉터 및 로그인/CAPTCHA/제한 상태 진단 |
| `gemini_drive_list` | `gdrive` CLI 읽기 전용 목록/검색 |
| `gemini_drive_collect` | Drive/Docs 결과물 수집(WebView2 직접 내보내기 또는 `gdrive` CLI) |
| `gemini_update_config` | 런타임 설정 조회/변경 |

## 업데이트 및 제거

**업데이트**(실행 파일 잠금을 피하기 위해 먼저 daemon을 종료합니다):

```powershell
.\target\release\gemini-web-mcp.exe cli shutdown
git pull
cargo build --release
.\target\release\gemini-web-mcp.exe cli install-skill
```

**제거**:

1. daemon 종료: `.\target\release\gemini-web-mcp.exe cli shutdown`
2. MCP 클라이언트 설정에서 `gemini-web-mcp` 항목 제거.
3. 필요 시 `%LOCALAPPDATA%\gemini-web-mcp\`(설정, 로그인 프로필, 상태, 결과물) 및 설치된 skill 폴더(`%USERPROFILE%\.gemini\config\skills\gemini-web-worker`) 삭제.

## 라이선스

[MIT](LICENSE)
