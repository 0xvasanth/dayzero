-- Counts one request. The key holds when its full limit is available again.
-- All times are in microseconds, by the clock of the server.
-- ARGV: time per request, time for the full limit.
-- Returns whether it is allowed, and how long until the full limit is available.
local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000000 + tonumber(time[2])
local interval, window = tonumber(ARGV[1]), tonumber(ARGV[2])
local backlog = math.max((tonumber(redis.call('GET', KEYS[1])) or now) - now, 0)
local after = backlog + interval
if after > window then
    return {0, backlog}
end
redis.call('SET', KEYS[1], string.format('%.0f', now + after), 'PX', math.ceil(after / 1000))
return {1, after}
