#!/bin/bash

FILL=Tritium_6

for file in /data-fast/numass-server/2024_11/$FILL/*; do   
        set=$(basename $file)
        set_n=${set:4}
        echo "Processing: ${set:4}"

        config_name="./${FILL}_${set}.yaml"

cat > $config_name <<-EOM
db_root: "/data-fast/numass-server"
run: 2024_11
processing:
    algorithm: !Trapezoid
        left: 6
        center: 15
        right: 6
        treshold: 16
        min_length: 16
        skip: Bad
        reset_detection:
            window: 10
            treshold: 800
            size: 110
    convert_to_kev: true
post_processing:
    steps:
        - DropBadBlocks: {}
        - MergeEvents:
            channel_rule: LegacyTopology
groups:
    $FILL:
        $set_n:
monitor: "/data-fast/monitor_11_2024.json"
EOM

cargo run --release --bin produce-data-cli -- $config_name

done




