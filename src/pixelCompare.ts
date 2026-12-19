/**
 * Paints into `out` where two pictures of the same size differ by more than `tolerance` in any
 * channel, over a faded grey of the first, and counts those pixels. All three hold RGBA.
 */
export function pixelDifference(a: Uint8ClampedArray, b: Uint8ClampedArray, tolerance: number, out: Uint8ClampedArray): number {
  let count = 0;
  for (let i = 0; i < a.length; i += 4) {
    if (Math.abs(a[i] - b[i]) > tolerance || Math.abs(a[i + 1] - b[i + 1]) > tolerance
      || Math.abs(a[i + 2] - b[i + 2]) > tolerance || Math.abs(a[i + 3] - b[i + 3]) > tolerance) {
      count++;
      out[i] = 255;
      out[i + 1] = 0;
      out[i + 2] = 64;
      out[i + 3] = 255;
    } else {
      const grey = 255 - (255 - (a[i] * 0.299 + a[i + 1] * 0.587 + a[i + 2] * 0.114)) * 0.3;
      out[i] = out[i + 1] = out[i + 2] = grey;
      out[i + 3] = a[i + 3];
    }
  }
  return count;
}
