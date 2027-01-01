#!/usr/bin/env bash
# An entity is looked up by its identity in an index, never by a search.
#
# `GlobalEntityId` and `UsdPrimPath` keep their own indexes through component
# hooks: `lunco_core::GlobalEntityIndex` and
# `lunco_usd_bevy_scene::prim_index::UsdPrimIndex`. A lookup takes the entity
# from the index and reads what else it needs with `query.get(entity)`.
#
# This check rejects the two forms in which such a search is written:
#
# - a query that yields entities with an identity and nothing that narrows them:
#   neither a `With`/`Added`/`Changed` filter nor another required component,
#   apart from the ones that nearly every scene entity has;
# - `World::iter_entities`, which visits every entity of the World.
#
# Test code and comments are skipped. A use that really needs every entity is
# listed below with the count accepted in its file and the reason, so a new one
# in the same file still fails, and so does an entry that is no longer needed.
#
# Usage: scripts/check_entity_indexes.sh

set -euo pipefail

cd "$(dirname "$0")/.."

# `path count`, with the reason above it.
ACCEPTED=$(cat <<'EOF'
# The indexes themselves take in the entities that are older than they are.
crates/lunco-core/src/entity_index.rs 1
crates/lunco-usd-bevy-scene/src/prim_index.rs 1
# The first pass takes in the prims that are older than the plugin; after it,
# lifecycle observers queue each arrival.
crates/lunco-usd-bevy-camera/src/camera_path.rs 1
crates/lunco-usd-sim-celestial/src/lib.rs 1
crates/lunco-usd-sim-domain/src/lib.rs 1
# The first pass, as above, and the telemetry declarations of a changed scene,
# which are read again for every prim that has no verdict yet.
crates/lunco-usd-sim-cosim/src/lib.rs 2
EOF
)

found="$(find crates -path '*/src/*' -name '*.rs' -print | sort | xargs perl -e '
    # Components that nearly every scene entity has, so they narrow nothing.
    my $broad = qr/^&(?:\x27static\s+)?(?:mut\s+)?(?:\w+::)*(?:Transform|GlobalTransform|CellCoord|Position|Rotation|Name|ChildOf|Visibility)$/;
    my $identity = qr/^(?:Ref<|Option<)?&?(?:\x27static\s+)?(?:\w+::)*(?:UsdPrimPath|GlobalEntityId)>*$/;
    my $brackets = qr/(<(?:[^<>]++|(?1))*+>)/;
    sub parts {
        my ($text) = @_;
        my ($depth, $part, @parts) = (0, "");
        for my $char (split //, $text) {
            $depth++ if $char =~ /[(<\[]/;
            $depth-- if $char =~ /[)>\]]/;
            if ($char eq "," && !$depth) { push @parts, $part; $part = ""; next }
            $part .= $char;
        }
        push @parts, $part;
        s/^\s+|\s+$//g for @parts;
        return grep { length } @parts;
    }
    for my $file (@ARGV) {
        open my $in, "<", $file or die "$file: $!";
        my $code = "";
        my $test_next = 0;
        while (<$in>) {
            s/\r$//;
            if (/^#\[cfg\((?:all\()?test\b/) { $test_next = 1 }
            elsif ($test_next && /^(?:pub )?mod \w+ \{/) { last }
            elsif (!/^#\[/) { $test_next = 0 }
            s{//.*}{};
            $code .= $_;
        }
        while ($code =~ /\.iter_entities\(\)/g) {
            print "$file ", 1 + (substr($code, 0, $-[0]) =~ tr/\n//), "\n";
        }
        while ($code =~ /\b(?:Query|QueryState|query|query_filtered|try_query|try_query_filtered)(?:::)?$brackets/g) {
            my ($at, $body) = ($-[0], $1);
            my @args = grep { !/^\x27\w+$/ } parts(substr $body, 1, -1);
            my ($data, $filter) = (@args, "", "");
            next unless $data =~ /^\((.*)\)$/s;
            my @fields = parts($1);
            next unless grep { $_ eq "Entity" || /EntityRef/ } @fields;
            my @identities = grep { $_ =~ $identity && !/^Option/ } @fields;
            next unless @identities;
            next if grep { $_ ne "Entity" && $_ !~ $identity && $_ !~ $broad && !/^(?:Option|Has)</ } @fields;
            next if $filter =~ /\b(?:With|Added|Changed)<\s*(?:\w+::)*+(?!(?:Transform|GlobalTransform|CellCoord|Position|RigidBody|Collider|UsdPrimPath|GlobalEntityId)\s*>)\w/;
            next if $filter =~ /\b(?:Added|Changed)</;
            next if $filter =~ /^(?:\w+::)*\w+$/; # a named filter
            print "$file ", 1 + (substr($code, 0, $at) =~ tr/\n//), "\n";
        }
    }
')"

awk '
    NR == FNR {
        if ($0 !~ /^#/ && NF) accepted[$1] = $2
        next
    }
    NF { count[$1]++; lines[$1] = lines[$1] " " $2 }
    END {
        for (file in count) if (count[file] > accepted[file] + 0) {
            printf "  FAIL  %s: %d search(es) of every entity, %d accepted; lines%s\n", file, count[file], accepted[file], lines[file]
            failed = 1
        }
        for (file in accepted) if (count[file] + 0 < accepted[file]) {
            printf "  FAIL  %s: accepts %d but has %d; lower or remove its entry\n", file, accepted[file], count[file]
            failed = 1
        }
        if (failed) {
            print "Take the entity from GlobalEntityIndex or UsdPrimIndex and read the rest"
            print "with query.get(entity), or name a marker component in the query. A use"
            print "that needs every entity is accepted in scripts/check_entity_indexes.sh"
            print "with the reason."
            exit 1
        }
        print "ok - no entity is searched for by its identity."
    }
' <(echo "$ACCEPTED") <(echo "$found")
