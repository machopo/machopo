// A worker whose `importScripts` waits for a script that stalls.
importScripts('/big?mib=200&stall&n=' + Math.random());
