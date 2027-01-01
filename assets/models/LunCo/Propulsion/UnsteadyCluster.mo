within LunCo.Propulsion;
model UnsteadyCluster "What a cluster of engines really blows out: engines that light one group after the other, and burning that is never even"
  // A flight model gives the engines that should burn and their steady thrust. Here is what comes out of them, for all
  // that depends on it: the flame, the sound and the shaking of the hull. All three so belong together.
  // Engines light and stop in groups, each fast. Every engine burns unevenly by `rough`, by itself, partly fast and partly
  // slowly as its pumps and feed lines wander. Of n engines the unevenness of the sum is 1/sqrt(n) of one engine's; it is
  // stronger on one side of the cluster than on the other, `lean`, by sqrt(2) of that.
  // How much of the exhaust freezes or gives light in thin air goes with a high power of its pressure, so what shows
  // varies `shows` times as much as the thrust.
  // Gas that is r away left the nozzles r/v ago. `out_0` to `out_5` are what the cluster blew out then: `since_s` ago for
  // `out_1`, and one `keep_s` earlier for each next one; `lean_x_n` and `lean_z_n` are its sides.
  // Not modelled: waves that build up inside a chamber, a hard start, a pump that fails.
  parameter Real rough = 0.03 "Unsteady part of one engine's thrust, root mean square; assumed, as in LunCo.Acoustics.HullVibration";
  parameter Real slow_share = 0.7 "Of its square, the share that wanders slowly; assumed";
  parameter Real slow_s(unit = "s") = 0.06 "Time constant of that; assumed";
  parameter Real shows = 12 "Change of what shows over change of thrust; assumed";
  parameter Integer groups = 3 "In which engines light and stop";
  parameter Real gap_s(unit = "s") = 0.2 "Between two groups; by eye from films of launches";
  parameter Real rise_s(unit = "s") = 0.04 "Time constant of an engine that lights; assumed";
  parameter Real fall_s(unit = "s") = 0.12 "The same as it stops; assumed";
  parameter Real keep_s(unit = "s") = 0.05 "Between two kept moments; three steps of the scene";
  parameter Real step_s(unit = "s") = 1/60 "Step of the random row: one step of the scene";
  parameter Real seed = 41227 "Start of the random row";
  input Real engines = 0 "That should burn";
  input Real thrust_n(unit = "N") = 0 "Their steady thrust together";
  output Real engines_out "Engines that burn now, with parts of an engine as it starts or stops";
  output Real thrust_out_n(unit = "N") "Thrust now";
  output Real thrust_full_n(unit = "N") "Thrust with all engines of the last change burning steadily";
  output Real share_out "Part of those engines that burns now";
  output Real uneven "Unevenness of what shows of one engine's gas, root mean square: how much the gas that leaves in one direction, mostly one engine's, differs from the rest";
  output Real since_s(unit = "s") "Time since the last kept moment";
  output Real out_0 "What shows of the gas that leaves now, against that of `thrust_full_n`";
  output Real out_1;
  output Real out_2;
  output Real out_3;
  output Real out_4;
  output Real out_5;
  output Real lean_x_0 "How much more of it leaves on the side of +x";
  output Real lean_x_1;
  output Real lean_x_2;
  output Real lean_x_3;
  output Real lean_x_4;
  output Real lean_x_5;
  output Real lean_z_0 "The same for +z";
  output Real lean_z_1;
  output Real lean_z_2;
  output Real lean_z_3;
  output Real lean_z_4;
  output Real lean_z_5;
  output Real clock_s(unit = "s") "Time of the model: gives the gas that leaves now its own lumps";
protected
  discrete Real row(start = seed, fixed = true);
  discrete Real wander[3](each start = 0, each fixed = true), ripple[3](each start = 0, each fixed = true);
  discrete Real steps(start = 0, fixed = true), kept_at(start = 0, fixed = true), turn(start = 0, fixed = true);
  discrete Real asked(start = 0, fixed = true), from(start = 0, fixed = true), moved(start = -100, fixed = true), each_n(start = 0, fixed = true);
  discrete Real full_n(start = 0, fixed = true);
  discrete Real kept[6](each start = 0, each fixed = true), kept_x[6](each start = 0, each fixed = true), kept_z[6](each start = 0, each fixed = true);
  parameter Real hold = exp(-step_s/slow_s);
  discrete Real come(start = 0, fixed = true) "Share of the last change that is through";
  discrete Real burning(start = 0, fixed = true), share(start = 0, fixed = true), part(start = 1, fixed = true);
  discrete Real mean(start = 0, fixed = true), side_x(start = 0, fixed = true), side_z(start = 0, fixed = true);
algorithm
  when sample(0, step_s) then
    steps := pre(steps) + 1;
    row := pre(row);
    for k in 1:3 loop
      row := LunCo.Acoustics.nextRandom(row);
      // An even spread from -sqrt(3) to sqrt(3) has a root mean square of 1; so has the slow part made from it.
      wander[k] := hold*pre(wander[k]) + sqrt(1 - hold^2)*3.4641016*(row/2147483647 - 0.5);
      row := LunCo.Acoustics.nextRandom(row);
      ripple[k] := sqrt(slow_share)*wander[k] + sqrt(1 - slow_share)*3.4641016*(row/2147483647 - 0.5);
    end for;
    // A scene can start with engines that burn.
    from := if steps < 1.5 then max(0, engines) else if abs(engines - pre(asked)) > 0.01 then pre(burning) else pre(from);
    moved := if steps < 1.5 then -100 else if abs(engines - pre(asked)) > 0.01 then time else pre(moved);
    asked := max(0, engines);
    // An engine that stops still has the thrust of before.
    each_n := if engines > 0.01 then thrust_n/engines else pre(each_n);
    part := if asked >= from then rise_s else fall_s;
    come := sum((if time > moved + (k - 1)*gap_s then 1 - exp(-(time - moved - (k - 1)*gap_s)/part) else 0) for k in 1:groups)/groups;
    burning := from + (asked - from)*come;
    share := if max(asked, from) > 0.01 then burning/max(asked, from) else 0;
    mean := rough*ripple[1]/sqrt(max(1, burning));
    side_x := rough*1.4142136*ripple[2]/sqrt(max(1, burning));
    side_z := rough*1.4142136*ripple[3]/sqrt(max(1, burning));
    turn := if pre(turn) > keep_s/step_s - 1.5 then 0 else pre(turn) + 1;
    kept_at := if turn < 0.5 then time else pre(kept_at);
    kept[6] := if turn < 0.5 then pre(kept[5]) else pre(kept[6]);
    kept_x[6] := if turn < 0.5 then pre(kept_x[5]) else pre(kept_x[6]);
    kept_z[6] := if turn < 0.5 then pre(kept_z[5]) else pre(kept_z[6]);
    kept[5] := if turn < 0.5 then pre(kept[4]) else pre(kept[5]);
    kept_x[5] := if turn < 0.5 then pre(kept_x[4]) else pre(kept_x[5]);
    kept_z[5] := if turn < 0.5 then pre(kept_z[4]) else pre(kept_z[5]);
    kept[4] := if turn < 0.5 then pre(kept[3]) else pre(kept[4]);
    kept_x[4] := if turn < 0.5 then pre(kept_x[3]) else pre(kept_x[4]);
    kept_z[4] := if turn < 0.5 then pre(kept_z[3]) else pre(kept_z[4]);
    kept[3] := if turn < 0.5 then pre(kept[2]) else pre(kept[3]);
    kept_x[3] := if turn < 0.5 then pre(kept_x[2]) else pre(kept_x[3]);
    kept_z[3] := if turn < 0.5 then pre(kept_z[2]) else pre(kept_z[3]);
    kept[2] := if turn < 0.5 then pre(kept[1]) else pre(kept[2]);
    kept_x[2] := if turn < 0.5 then pre(kept_x[1]) else pre(kept_x[2]);
    kept_z[2] := if turn < 0.5 then pre(kept_z[1]) else pre(kept_z[2]);
    full_n := max(asked, from)*each_n;
    kept[1] := burning*each_n*(1 + mean*shows);
    kept_x[1] := side_x*shows;
    kept_z[1] := side_z*shows;
  end when;
equation
  assert(groups >= 1 and rise_s > 0 and fall_s > 0 and slow_s > 0 and keep_s >= step_s and slow_share >= 0 and slow_share <= 1, "UnsteadyCluster requires a group, times above 0 and a share from 0 to 1");
  engines_out = burning;
  thrust_out_n = max(0, burning*each_n*(1 + mean));
  clock_s = time;
  since_s = time - kept_at;
  thrust_full_n = full_n;
  share_out = share;
  uneven = rough*shows;
  out_0 = kept[1]/max(1, full_n);
  lean_x_0 = side_x*shows;
  lean_z_0 = side_z*shows;
  out_1 = kept[2]/max(1, full_n);
  out_2 = kept[3]/max(1, full_n);
  out_3 = kept[4]/max(1, full_n);
  out_4 = kept[5]/max(1, full_n);
  out_5 = kept[6]/max(1, full_n);
  lean_x_1 = kept_x[2];
  lean_x_2 = kept_x[3];
  lean_x_3 = kept_x[4];
  lean_x_4 = kept_x[5];
  lean_x_5 = kept_x[6];
  lean_z_1 = kept_z[2];
  lean_z_2 = kept_z[3];
  lean_z_3 = kept_z[4];
  lean_z_4 = kept_z[5];
  lean_z_5 = kept_z[6];
end UnsteadyCluster;
