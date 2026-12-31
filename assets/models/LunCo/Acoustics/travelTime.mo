within LunCo.Acoustics;
function travelTime "How long the sound that arrives now has travelled, from the distances of the past"
  // Sound that left some time ago arrives now if its way took just that time. The latest such moment counts. A source that
  // comes closer faster than sound has none until its boom arrives: nothing is heard before it.
  input Real kept[:] "Distances in a ring: the newest at `newest`, the one before it one place lower (m)";
  input Integer newest;
  input Integer filled "How many places hold a value";
  input Real step_s "Time between two of them (s)";
  input Real sound_mps "Speed of sound on the way (m/s)";
  output Real travel_s "More than all of the past that is kept if no sound of it arrives now (s)";
protected
  Integer n = size(kept, 1);
  Integer place;
  Real late "Time since it left, less its time on the way (s)";
  Real before;
  Boolean found;
algorithm
  travel_s := filled*step_s;
  found := false;
  before := -kept[newest]/sound_mps;
  for back in 1:n - 1 loop
    if back < filled and not found then
      place := if newest - back < 1 then newest - back + n else newest - back;
      late := back*step_s - kept[place]/sound_mps;
      if late >= 0 then
        found := true;
        travel_s := (back - 1 + before/(before - late))*step_s;
      end if;
      before := late;
    end if;
  end for;
end travelTime;
