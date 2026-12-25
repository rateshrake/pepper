// Frame-scheduling helpers for Hub canvas animations.

export function shouldAnimate(liveCount: number, visibility: string, windowShown: boolean): boolean {
  return liveCount > 0 && windowShown && visibility !== "hidden";
}

export function onScreen(rect: DOMRect, vw: number, vh: number): boolean {
  return rect.width > 0 && rect.height > 0 && rect.bottom >= 0 && rect.top <= vh && rect.right >= 0 && rect.left <= vw;
}
