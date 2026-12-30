//! 빠른 열기(⌘P) — 모달 피커를 그대로 쓴다.
//!
//! 현행 Swift `QuickOpenSheet` 과 같다: 지금 폴더의 파일(저장소면 git 목록, 아니면 무거운 폴더를 건너뛴 걷기,
//! 5만 상한)을 퍼지 순위(`FuzzyMatcher` 규칙)로 상위 200개 보이고, 고르면 에디터 탭으로 연다(같은 파일 탭이 있으면
//! 그리로). 목록은 백그라운드에서 읽고, 다 읽으면 지금 검색어로 다시 순위를 매긴다.

use std::cell::RefCell;
use std::rc::Rc;

use beamlink_git::search;
use gpui::{Context, Window};

use super::dialog::Dialog;
use super::model::picker::PickerItem;
use super::picker::PickerPurpose;
use super::view::WorkspaceView;
use crate::l10n::tr;

/// 한 번에 보이는 최대 개수(현행 200).
pub const SHOWN: usize = 200;

/// 검색어 → 피커 항목(제목 = 파일 이름, 흐린 글자 = 상위 폴더).
pub fn ranked_items(query: &str, files: &[String]) -> Vec<PickerItem> {
    search::fuzzy_rank(query.trim(), files, SHOWN)
        .into_iter()
        .map(|rel| {
            let (folder, name) = match rel.rsplit_once('/') {
                Some((folder, name)) => (Some(folder.to_string()), name.to_string()),
                None => (None, rel.clone()),
            };
            let mut item = PickerItem::new(rel, name);
            item.detail = folder;
            item
        })
        .collect()
}

impl WorkspaceView {
    /*
     * ⌘P: 지금 폴더(없으면 아무것도 안 함)의 파일 피커.
     *
     * 원격 범위 (사용자 승인 B3)
     * 변경 전 정책 - 지금 폴더 값을 늘 이 Mac 경로로 보고 목록을 읽었다(원격 범위 값 `machine:…` 은 결과가 없었다).
     * 변경 후 정책 - 범위가 원격 머신이면 그 Mac 에 `search.files` 를 보내 목록을 쪽으로 이어 받고([`crate::remote::fs::
     *   remote_files`]), 피커 root 는 그 Mac 의 폴더다(고르면 같은 원격 범위의 에디터 탭으로 열린다). 붙어 있지 않으면
     *   열지 않는다. 받지 못하면 빈 목록.
     * 변경 이유 - 원격 범위에서도 ⌘P 가 로컬과 같게.
     * 영향 범위 - 원격 범위의 ⌘P 만. 이 Mac 범위는 그대로.
     */
    pub(super) fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let (root, backend) = match self.active_remote() {
            Some((source, folder)) => {
                let Some(backend) = self.machines().and_then(|m| m.backend(&source, &folder))
                else {
                    return;
                };
                (folder, Some(backend))
            }
            None => (scope, None),
        };
        let files: Rc<RefCell<Vec<String>>> = Rc::default();
        self.open_picker_overlay(
            PickerPurpose::QuickOpen {
                root: root.clone(),
                files: files.clone(),
            },
            tr("Go to File…"),
            Vec::new(),
            None,
            window,
            cx,
        );
        let path = root.clone();
        let work = cx.background_executor().spawn(async move {
            match backend {
                Some(backend) => {
                    crate::remote::fs::remote_files(&backend.app, &path).unwrap_or_default()
                }
                None => search::list_files(std::path::Path::new(&path)),
            }
        });
        cx.spawn(async move |view, cx| {
            let listed = work.await;
            let _ = view.update(cx, |view, cx| {
                // 그사이 피커가 닫혔거나 다른 피커로 바뀌었으면 버린다.
                let Some(Dialog::Picker(picker)) = &mut view.dialog else {
                    return;
                };
                let PickerPurpose::QuickOpen { files: shown, .. } = &picker.purpose else {
                    return;
                };
                if !Rc::ptr_eq(shown, &files) {
                    return;
                }
                *files.borrow_mut() = listed;
                let query = picker.field.read(cx).text().to_string();
                let items = ranked_items(&query, &files.borrow());
                picker.state.set_ranked(&query, items);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_show_name_and_folder_in_rank_order() {
        let files: Vec<String> = ["src/workspace/view.rs", "src/view.rs", "README.md"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let items = ranked_items("view", &files);
        assert_eq!(items[0].id, "src/view.rs");
        assert_eq!(
            (items[0].title.as_str(), items[0].detail.as_deref()),
            ("view.rs", Some("src"))
        );
        assert_eq!(items.len(), 2);
        let all = ranked_items("", &files);
        assert_eq!(all[2].detail, None, "루트 파일은 폴더 글자가 없다");
    }
}
