// 卡片放大 / 还原（提交历史、待提交变更、日志卡通用）
// 独立文件：可被 node/headless 直接加载做量测（同 log-collapse.js 范式）
(function () {
  "use strict";

  let restorePos = null; // { parent, next }：还原插入位置

  function zoomCard(card) {
    if (card.classList.contains("zoomed")) return restoreZoom();
    const ov = document.getElementById("ph-zoom");
    if (!ov) return;
    restorePos = { parent: card.parentNode, next: card.nextSibling };
    ov.appendChild(card);
    ov.classList.remove("hidden");
    card.classList.add("zoomed");
    // 放大的是日志卡时，贴到最新
    const body = card.querySelector(".ph-log-body");
    if (body) body.scrollTop = body.scrollHeight;
  }

  function restoreZoom() {
    const ov = document.getElementById("ph-zoom");
    const card = ov && ov.querySelector(".zoomed");
    if (!card || !restorePos) return;
    card.classList.remove("zoomed");
    restorePos.parent.insertBefore(card, restorePos.next);
    restorePos = null;
    ov.classList.add("hidden");
  }

  // 事件委托：⛶ 按钮切换放大；点遮罩空白处或按 Esc 还原
  document.addEventListener("click", (e) => {
    const zbtn = e.target.closest("[data-zoom]");
    if (zbtn) {
      const card = zbtn.closest(".ph-card, .ph-log-card");
      if (card) zoomCard(card);
      return;
    }
    if (e.target.id === "ph-zoom") restoreZoom();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !document.getElementById("ph-zoom").classList.contains("hidden")) restoreZoom();
  });

  // 挂全局：app.js 在切视图/清卡时调用 restoreZoom()
  window.zoomCard = zoomCard;
  window.restoreZoom = restoreZoom;
})();
