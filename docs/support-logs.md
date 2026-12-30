# BeamLink 맥앱 로그 수집 안내 (고객용)

문제 해결 시 고객이 보내줄 로그 위치를 정리한다. 지원팀이 로그를 요청하면
아래 경로에서 파일을 찾아 보내달라고 안내하면 된다.

## 앱 로그

BeamLink 맥앱이 실행 중에 남기는 로그 파일.

| 항목 | 값 |
|---|---|
| 경로 | `~/Library/Logs/BeamLink/app.log` |
| 회전 | 2MB 넘으면 `app.log.1`로 백업 후 새 파일 시작 |
| 포함 내용 | 연결/페어링/전송/오류 시각과 메시지 |

Finder에서 열기:

1. Finder 열기 (⌘⇧G — "폴더로 이동")
2. `~/Library/Logs/BeamLink` 입력 → 이동
3. `app.log` (및 `app.log.1`) 복사해서 문의에 첨부

## 성능 로그 (선택)

| 항목 | 값 |
|---|---|
| 경로 | `~/Library/Logs/BeamLink/performance/` |
| 포함 내용 | CPU/메모리/네트워크 시계열 CSV |

화면이 느리거나 끊기는 문제면 `performance/` 폴더의 최신 CSV도 함께 보내면 좋다.

## 시스템 크래시 리포트

앱이 강제 종료되면 macOS가 크래시 리포트를 남긴다.

| 항목 | 값 |
|---|---|
| 경로 | `~/Library/Logs/DiagnosticReports/` |
| 파일명 | `BeamLinkApp-<날짜>-<시간>.ips` |

Finder에서 열기:

1. Finder 열기 (⌘⇧G)
2. `~/Library/Logs/DiagnosticReports` 입력 → 이동
3. 가장 최근의 `BeamLinkApp-*.ips` 파일을 문의에 첨부

## 문의 메일

```
보내는 곳: help@getbeamlink.com
제목: [BeamLink 지원] <현상 한 줄>
첨부: app.log (+ app.log.1), 크래시 .ips, 있으면 performance CSV
본문: 어떤 상황에서 문제가 생겼는지, 몇 시쯤인지 간단히
```
