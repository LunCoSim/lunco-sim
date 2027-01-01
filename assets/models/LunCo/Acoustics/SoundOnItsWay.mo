within LunCo.Acoustics;
model SoundOnItsWay "Part of a ring of moments to come: what is sent now is added to the moments at which it will arrive"
  // RocketNoise uses several of these side by side: the simulator's work grows with the square of one ring's length.
  parameter Integer places = 40 "Moments in this part";
  parameter Integer before = 0 "Moments of the ring in the parts before this one";
  parameter Integer all = 200 "Moments of the whole ring";
  parameter Real step_s(unit = "s") = 0.05 "Length of a moment";
  input Real now_at "Place in the ring of the moment that is heard now";
  input Real from "First arrival of what was sent since the last step, in moments from now";
  input Real to "Last arrival";
  input Real along "Moments that sound needs along the body";
  input Real sends "1: what is sent now counts; 0: it does not";
  input Real past "Above 0: the source has done the same for long, and this many moments of it arrive in each moment up to `to`";
  input Real gas "Push of the engines' gas over distance";
  input Real body "Push of the body over distance";
  input Real noise "Mean square of the noise at the listener";
  input Real distance_m;
  output Real push_now(start = 0, fixed = true) "Of the moment heard now, or 0 if it is in another part: push of gas and body";
  output Real noise_now(start = 0, fixed = true) "Noise";
  output Real sent_now(start = 0, fixed = true) "Seconds sent for each second heard";
  output Real way_now(start = 0, fixed = true) "The same times the distance";
protected
  discrete Real ahead[places](each start = 0, each fixed = true) "Moments until this one is heard";
  discrete Real gas_part[places](each start = 0, each fixed = true) "Share of what is sent now that arrives in this moment";
  discrete Real body_part[places](each start = 0, each fixed = true);
  discrete Real push[places](each start = 0, each fixed = true);
  discrete Real loud[places](each start = 0, each fixed = true);
  discrete Real sent[places](each start = 0, each fixed = true);
  discrete Real way[places](each start = 0, each fixed = true);
equation
  when sample(0, step_s) then
    for k in 1:places loop
      ahead[k] = if k + before >= now_at then k + before - now_at else k + before - now_at + all;
      gas_part[k] = if past > 0 then past*max(0, min(1, to - ahead[k])) else sends*max(0, min(to, ahead[k] + 1) - max(from, ahead[k]))/(to - from);
      body_part[k] = if past > 0 then past*max(0, min(1, (to + 0.5*along - ahead[k])/(1 + along))) else sends*max(0, min(to + 0.5*along, ahead[k] + 1) - max(from - 0.5*along, ahead[k]))/(to - from + along);
    end for;
    for k in 1:places loop
      // The moment that was heard last is free again and stands for the furthest one.
      push[k] = (if ahead[k] > all - 1.5 then 0 else pre(push[k])) + gas_part[k]*gas + body_part[k]*body;
      loud[k] = (if ahead[k] > all - 1.5 then 0 else pre(loud[k])) + gas_part[k]*noise;
      sent[k] = (if ahead[k] > all - 1.5 then 0 else pre(sent[k])) + gas_part[k];
      way[k] = (if ahead[k] > all - 1.5 then 0 else pre(way[k])) + gas_part[k]*distance_m;
    end for;
    push_now = sum(if ahead[k] < 0.5 then push[k] else 0 for k in 1:places);
    noise_now = sum(if ahead[k] < 0.5 then loud[k] else 0 for k in 1:places);
    sent_now = sum(if ahead[k] < 0.5 then sent[k] else 0 for k in 1:places);
    way_now = sum(if ahead[k] < 0.5 then way[k] else 0 for k in 1:places);
  end when;
end SoundOnItsWay;
