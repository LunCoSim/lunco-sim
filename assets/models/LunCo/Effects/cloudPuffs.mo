within LunCo.Effects;
function cloudPuffs "Lumps of a cloud, 0 to 1, age seconds into one swelling; seed tells one swelling from the next"
  input Real x, y, z, age, seed;
  output Real lump;
protected
  Real s, qx, qy, qz, wx, wy, wz, ax, az, ex, ey, ez, fx, fy, fz, gx, gy, gz;
algorithm
  // The whole pattern grows outwards from the source and rises, so a lump keeps its
  // round shape as it goes.
  s := exp(-(age - 3.5)*0.13);
  qx := x*s + seed*17.3; qy := y*s - age*3.0 + seed*17.3; qz := z*s + seed*17.3;
  // A slow noise pushes the point about and each layer is turned its own way, so that the
  // square cells of the noise line up neither with each other nor with the ground.
  wx := qx + 70*(latticeNoise(qx*0.019 + 3.1, qy*0.019 + 3.1, qz*0.019 + 3.1) - 0.5);
  wy := qy + 70*(latticeNoise(qx*0.019 + 11.7, qy*0.019 + 11.7, qz*0.019 + 11.7) - 0.5);
  wz := qz + 70*(latticeNoise(qx*0.019 + 23.3, qy*0.019 + 23.3, qz*0.019 + 23.3) - 0.5);
  ax := 0.866*wx - 0.5*wz; az := 0.5*wx + 0.866*wz;
  ex := 0.8*wy + 0.6*wz; ey := -0.8*wx + 0.36*wy - 0.48*wz; ez := -0.6*wx - 0.48*wy + 0.64*wz;
  fx := 0.8*ey + 0.6*ez; fy := -0.8*ex + 0.36*ey - 0.48*ez; fz := -0.6*ex - 0.48*ey + 0.64*ez;
  gx := 0.8*fy + 0.6*fz; gy := -0.8*fx + 0.36*fy - 0.48*fz; gz := -0.6*fx - 0.48*fy + 0.64*fz;
  // Each layer is folded about its middle: round lumps with sharp folds between them.
  lump := abs(2*latticeNoise(ax*0.011, (0.94*wy - 0.342*az)*0.011, (0.342*wy + 0.94*az)*0.011) - 1)*0.48
    + abs(2*latticeNoise(ex*0.027 + 7, ey*0.027 + 7, ez*0.027 + 7) - 1)*0.28
    + abs(2*latticeNoise(fx*0.068 + 19, fy*0.068 + 19, fz*0.068 + 19) - 1)*0.16
    + abs(2*latticeNoise(gx*0.17 + 5, gy*0.17 + 5, gz*0.17 + 5) - 1)*0.08;
end cloudPuffs;
