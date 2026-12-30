//! 내장 기능 목록과 내장 웹 자산.
//!
//! 외부 확장은 없다 — 설치·활성 절차 없이 아래 목록이 앱과 함께 항상 있다. 웹 표면을 쓰는 기능의 페이지는
//! 실행 파일에 넣어(`include_bytes!`) 번들 파일이 바뀌어도 배포한 바이트만 서빙한다. 페이지가 아직 없는 기능
//! 은 `assets` 가 비어 있다.

/// 내장 기능 하나가 화면에 그려지는 방식(혼종).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// 웹뷰 페이지(`beamlink-ext://<주인>/`).
    Web,
    /// gpui 네이티브.
    Native,
}

/// 내장 기능 하나.
#[derive(Debug, Clone, Copy)]
pub struct Builtin {
    /// 주인 이름(스킴 host·저장소 파일 이름).
    pub owner: &'static str,
    pub surface: Surface,
    /// (경로, 바이트). 웹 표면만.
    pub assets: &'static [(&'static str, &'static [u8])],
}

/// 확인용 진단 페이지(`BEAMLINK_EXT_DIAG=1` 일 때만 열린다).
pub const DIAG: &str = "diag";

/// 내장 4종(git 패널·deck 탭 웹뷰 1단계, files 는 트리 네이티브 + 에디터 웹뷰, ai-usage 네이티브)과 진단
/// 페이지.
pub const BUILTINS: &[Builtin] = &[
    // git 패널(index.html)·diff 탭(diff.html), 페이지는 새로 작성.
    Builtin {
        owner: "git",
        surface: Surface::Web,
        assets: &[
            ("index.html", include_bytes!("assets/git/index.html")),
            ("diff.html", include_bytes!("assets/git/diff.html")),
            ("common.js", include_bytes!("assets/git/common.js")),
            ("common.css", include_bytes!("assets/git/common.css")),
            ("panel.js", include_bytes!("assets/git/panel.js")),
            ("panel.css", include_bytes!("assets/git/panel.css")),
            ("diff.js", include_bytes!("assets/git/diff.js")),
            ("diff.css", include_bytes!("assets/git/diff.css")),
        ],
    },
    // files 에디터 탭(editor.html). 트리는 네이티브. 공용 스크립트·스타일은 git 페이지와 같은
    // 파일, 편집 엔진은 tools/editor-bundle 에서 만든 CodeMirror 6 번들.
    Builtin {
        owner: "files",
        surface: Surface::Web,
        assets: &[
            ("editor.html", include_bytes!("assets/files/editor.html")),
            ("editor.js", include_bytes!("assets/files/editor.js")),
            ("editor.css", include_bytes!("assets/files/editor.css")),
            (
                "codemirror.js",
                include_bytes!("assets/files/codemirror.js"),
            ),
            // 미리보기·포맷 때만 페이지가 늦게 읽는 번들(같은 도구에서 만든다).
            ("mermaid.js", include_bytes!("assets/files/mermaid.js")),
            ("format.js", include_bytes!("assets/files/format.js")),
            ("common.js", include_bytes!("assets/git/common.js")),
            ("common.css", include_bytes!("assets/git/common.css")),
        ],
    },
    // deck 탭(index.html, 화면은 문맥 view 로), 페이지는 새로 작성. 공용 스크립트·스타일은 git 과 같은 파일.
    Builtin {
        owner: "deck",
        surface: Surface::Web,
        assets: &[
            ("index.html", include_bytes!("assets/deck/index.html")),
            ("deck.js", include_bytes!("assets/deck/deck.js")),
            ("deck.css", include_bytes!("assets/deck/deck.css")),
            // 노트 메모 에디터가 늦게 읽는 편집 엔진(files 에디터와 같은 번들).
            (
                "codemirror.js",
                include_bytes!("assets/files/codemirror.js"),
            ),
            ("common.js", include_bytes!("assets/git/common.js")),
            ("common.css", include_bytes!("assets/git/common.css")),
        ],
    },
    Builtin {
        owner: "ai-usage",
        surface: Surface::Native,
        assets: &[],
    },
    Builtin {
        owner: DIAG,
        surface: Surface::Web,
        assets: &[
            ("index.html", include_bytes!("assets/diag/index.html")),
            ("diag.css", include_bytes!("assets/diag/diag.css")),
            ("diag.js", include_bytes!("assets/diag/diag.js")),
        ],
    },
];

/// 주인 이름으로 내장 기능.
pub fn find(owner: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|builtin| builtin.owner == owner)
}

/// 주인의 내장 자산(정규화된 경로로).
pub fn asset(owner: &str, path: &str) -> Option<&'static [u8]> {
    find(owner)?
        .assets
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, bytes)| *bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext::rules;

    /// tools/editor-bundle 에서 만든 라이브러리 번들(우리 페이지 코드가 아니다).
    const LIBRARY_BUNDLES: [&str; 3] = ["codemirror.js", "mermaid.js", "format.js"];

    #[test]
    fn builtins_are_the_four_plus_diag_with_valid_names() {
        let owners: Vec<_> = BUILTINS.iter().map(|b| b.owner).collect();
        assert_eq!(owners, ["git", "files", "deck", "ai-usage", "diag"]);
        for builtin in BUILTINS {
            assert!(rules::valid_owner(builtin.owner), "{}", builtin.owner);
            for (path, bytes) in builtin.assets {
                assert_eq!(rules::normalize_path(path).as_deref(), Some(*path));
                assert!(!bytes.is_empty(), "{}/{path}", builtin.owner);
            }
            if builtin.surface == Surface::Native {
                assert!(builtin.assets.is_empty(), "{}", builtin.owner);
            }
        }
    }

    #[test]
    fn assets_are_found_only_under_their_owner() {
        assert!(asset("diag", "index.html").is_some());
        assert!(asset("diag", "missing.js").is_none());
        assert!(asset("git", "diag.js").is_none());
        assert!(asset("files", "index.html").is_none());
        assert!(asset("nope", "index.html").is_none());
        // 페이지 스크립트는 파일로만(인라인 없음 — CSP 가 막는다).
        for (owner, page) in [
            ("diag", "index.html"),
            ("git", "index.html"),
            ("git", "diff.html"),
            ("files", "editor.html"),
            ("deck", "index.html"),
        ] {
            let html = std::str::from_utf8(asset(owner, page).unwrap()).unwrap();
            assert!(html.contains(r#"<script src="#), "{owner}/{page}");
            assert!(!html.contains("<script>"), "{owner}/{page}");
            // 페이지가 부르는 파일은 모두 같은 주인의 자산.
            for part in html.split(['"']) {
                if part.ends_with(".js") || part.ends_with(".css") {
                    assert!(asset(owner, part).is_some(), "{owner}/{part}");
                }
            }
        }
    }

    #[test]
    fn git_pages_never_build_markup_from_strings() {
        // 파일 이름·커밋 메시지·파일 내용이 마크업으로 해석되지 않게(textContent 만). 우리 페이지 코드만 본다 —
        // 라이브러리 번들(codemirror.js·mermaid.js·format.js)은 제외.
        let pages = find("git")
            .unwrap()
            .assets
            .iter()
            .chain(find("files").unwrap().assets)
            .chain(find("deck").unwrap().assets);
        for (path, bytes) in pages {
            if path.ends_with(".js") && !LIBRARY_BUNDLES.contains(path) {
                let source = std::str::from_utf8(bytes).unwrap();
                for banned in [
                    "innerHTML",
                    "outerHTML",
                    "insertAdjacentHTML",
                    "document.write",
                    "eval(",
                ] {
                    assert!(!source.contains(banned), "{path}: {banned}");
                }
            }
        }
    }
}
