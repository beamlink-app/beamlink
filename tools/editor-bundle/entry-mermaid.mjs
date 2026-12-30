// Mermaid 다이어그램 그리기 번들. 크기가 커서 에디터 첫 로드에 넣지 않고, 미리보기가
// 다이어그램을 그릴 때만 페이지가 <script src="mermaid.js"> 로 늦게 불러온다. 우리 페이지 코드는 전역
// window.BLMermaid 만 본다 — 결과 SVG 는 페이지가 이미지(blob)로만 보인다(스크립트·바깥 자원이 돌지 않게).

import mermaid from "mermaid";

window.BLMermaid = mermaid;
