/**
 * 测试环境准备。
 *
 * 组件测试不需要真实的 Tauri 运行时，各测试自行 mock `../lib/ipc`。
 * 这里只补 jsdom 缺失、且与 user-event 不冲突的浏览器 API。
 *
 * 注意：不要在这里定义 `navigator.clipboard`——user-event 会自行安装它，
 * 提前定义会导致 "Cannot redefine property: clipboard"。
 */

// 组件里的自动滚动，jsdom 未实现。
if (!Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = () => {};
}
