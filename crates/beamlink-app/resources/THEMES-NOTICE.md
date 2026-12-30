# 번들 터미널 테마

`themes/` 의 파일은 iTerm2-Color-Schemes 공개 저장소의 Ghostty 형식 테마 모음을 그대로 넣은 것이다.

- 출처: https://github.com/mbadolato/iTerm2-Color-Schemes `ghostty/`
- 기준 커밋: `627499e986ea70688cc241b9d7d316d3d0fbc856` (2026-12-05), 1,245개
- 라이선스: 모음 전체 MIT(`THEMES-LICENSE.txt`). 개별 테마의 저작권은 각 제작자에게 있다(모음 라이선스 본문 참고).
- 갱신: 같은 저장소의 `ghostty/` 폴더를 받아 이 폴더를 통째로 바꾸고 기준 커밋을 고친다. 파일 이름이 테마 이름이다.

앱은 내장 2종 → 이 폴더(앱 번들 `Contents/Resources/themes`) → 사용자 테마 폴더 순으로 읽고, 같은 이름이면
뒤에 읽은 것이 이긴다(`workspace/style/catalog.rs`).
